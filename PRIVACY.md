# LinkedVault privacy policy

This statement covers the LinkedVault Windows desktop app, including v0.2.30.

## What stays on your computer

LinkedVault keeps settings, queues, download history, library records and notes in local files and a SQLite database. The default data folder is `LinkVaultData` beside the executable. The `LINKVAULT_DATA_DIR` environment variable can change that location. Downloads and clipping files may also be in folders you choose.

The saved LinkedIn session cookie is protected using Windows DPAPI. Treat session files, browser profiles, logs, archives and backups as private. Ordinary media files and notes are not protected by that cookie encryption. Never include cookies, account details or private download links in a public issue.

## When the app goes online

- **Updates.** At launch, LinkedVault automatically requests update metadata from GitHub Releases. You can also check manually and install an update. GitHub and its delivery services receive normal network request information such as your IP address, request time and client headers. Opening the app can cause this check even when you only plan to read local files.
- **Content.** When you open or queue online content, authenticate, request playback or schedule downloads, the app and its helpers contact the selected providers and their content delivery services. These requests can include URLs, content identifiers, language choices and relevant session information for authenticated requests. Scheduled jobs can run later without another click.
- **Optional helpers.** Installing media tools retrieves a manifest and files from the [media toolchain releases](https://github.com/Howard-Starfield/Infield-media-toolchain/releases). Media tools can contact the requested service to retrieve media and captions. Embedded web pages and Windows WebView2 may store cookies and cached data separately.

See the privacy policies for [GitHub](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement), [LinkedIn](https://www.linkedin.com/legal/privacy-policy), [Coursera](https://www.coursera.org/about/privacy), [World Journal](https://www.worldjournal.com/page/topic/17655), [Google and YouTube](https://policies.google.com/privacy) and [Microsoft](https://privacy.microsoft.com/privacystatement).

## Control and removal

Cancel scheduled jobs before removing the app. To uninstall, exit LinkedVault and select **Settings → Apps → Installed apps → LinkedVault → Uninstall** in Windows. Back up any notes or archives you want to keep first. Check for remaining data folders, downloads and backups afterward. Delete only files you no longer need. To revoke a session, use the provider's own account settings. Uninstalling the app cannot erase records held by external providers.

For privacy or security concerns, follow the [security reporting instructions](SECURITY.md).
