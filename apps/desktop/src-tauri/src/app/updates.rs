use tokio::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_updater::{Update, UpdaterExt};

pub struct PendingUpdate(Mutex<Option<Update>>);

const UPDATE_BUSY: &str = "An update check or installation is already in progress";

impl Default for PendingUpdate {
    fn default() -> Self {
        Self(Mutex::new(None))
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct UpdateMetadata {
    version: String,
    current_version: String,
}

#[tauri::command]
pub async fn check_for_app_update(
    app: AppHandle,
    pending_update: State<'_, PendingUpdate>,
) -> Result<Option<UpdateMetadata>, String> {
    let mut pending = pending_update.0.try_lock().map_err(|_| UPDATE_BUSY)?;
    let updater = app
        .updater()
        .map_err(|error| format!("Updater unavailable: {error}"))?;
    let update = tokio::time::timeout(std::time::Duration::from_secs(30), updater.check())
        .await
        .map_err(|_| "Update check timed out. Try again.".to_string())?
        .map_err(|error| format!("Update check failed: {error}"))?;

    let metadata = update.as_ref().map(|update| UpdateMetadata {
        version: update.version.clone(),
        current_version: update.current_version.clone(),
    });

    *pending = update;
    Ok(metadata)
}

#[tauri::command]
pub async fn install_app_update(pending_update: State<'_, PendingUpdate>) -> Result<(), String> {
    install_pending(&pending_update.0, async |update| {
        update
            .download_and_install(|_, _| {}, || {})
            .await
            .map_err(|error| format!("Update install failed: {error}"))
    })
    .await
}

// Borrow the candidate through the install. A failed or dropped future releases
// the async lock without consuming the candidate or overwriting a later check.
async fn install_pending<T>(
    pending: &Mutex<Option<T>>,
    install: impl AsyncFnOnce(&T) -> Result<(), String>,
) -> Result<(), String> {
    let mut slot = pending.try_lock().map_err(|_| UPDATE_BUSY)?;
    let update = slot.as_ref().ok_or("No pending update is available")?;
    install(update).await?;
    *slot = None;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn failed_install_keeps_the_same_candidate_until_retry_succeeds() {
        let pending = Mutex::new(Some(42));
        let result = install_pending(&pending, async |_| Err("offline".into())).await;
        assert_eq!(result.unwrap_err(), "offline");
        install_pending(&pending, async |candidate| {
            assert_eq!(*candidate, 42);
            Ok(())
        })
        .await
        .unwrap();
        assert!(pending.try_lock().unwrap().is_none());
        assert!(install_pending(&pending, async |_| Ok(())).await.is_err());
    }

    #[tokio::test]
    async fn concurrent_install_is_rejected_and_cancellation_preserves_retry() {
        let pending = Mutex::new(Some(42));
        {
            let attempt = install_pending(&pending, async |_| std::future::pending().await);
            tokio::pin!(attempt);
            tokio::select! {
                biased;
                _ = &mut attempt => panic!("installation should still be pending"),
                _ = std::future::ready(()) => {}
            }
            assert_eq!(
                install_pending(&pending, async |_| Ok(()))
                    .await
                    .unwrap_err(),
                UPDATE_BUSY
            );
        }
        install_pending(&pending, async |_| Ok(())).await.unwrap();
    }
}
