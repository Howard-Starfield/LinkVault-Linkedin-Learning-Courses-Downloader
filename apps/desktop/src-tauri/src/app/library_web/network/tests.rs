use super::super::tests::fixture;
use super::*;
use reqwest::{Client, RequestBuilder};
use serde_json::{json, Value};

async fn status(request: RequestBuilder) -> u16 {
    request.send().await.unwrap().status().as_u16()
}

#[test]
fn setup_uses_only_public_profile_data_and_never_overwrites_an_export() {
    let profile = Profile::new(Ipv4Addr::new(192, 168, 1, 9)).unwrap();
    let data = windows_setup(profile.ip, &profile.root).unwrap();
    let text = std::str::from_utf8(&data).unwrap();
    assert!(text.is_ascii() && text.len() < 8191);
    assert!(text.contains("192.168.1.9") && text.contains(":43621/"));
    assert!(text.contains(&profile.fingerprint()));
    assert!(text.contains(&STANDARD.encode(&profile.root)));
    assert!(text.contains("'Root', 'CurrentUser'"));
    assert!(!text.contains("LocalMachine") && !text.contains("#pair="));
    assert!(!text.contains(&STANDARD.encode(&profile.cert)));
    assert!(windows_setup(Ipv4Addr::LOCALHOST, &profile.root).is_err());
    assert!(windows_setup(Ipv4Addr::new(8, 8, 8, 8), &profile.root).is_err());
    assert!(windows_setup(profile.ip, &[]).is_err());
    assert!(windows_setup(profile.ip, &[0; 2049]).is_err());

    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("LinkedVault-Setup.cmd");
    assert!(save_export(&dest, "cer", &profile.root).is_err());
    save_export(&dest, "cmd", &data).unwrap();
    assert!(save_export(&dest, "cmd", b"replacement").is_err());
    assert_eq!(std::fs::read(dest).unwrap(), data);
    let cert = dir.path().join("Home.cer");
    save_export(&cert, "cer", &profile.root).unwrap();
    assert_eq!(std::fs::read(cert).unwrap(), profile.root);
}

#[test]
fn windows_setup_checks_the_certificate_before_touching_windows_trust() {
    let profile = Profile::new(Ipv4Addr::new(10, 0, 0, 7)).unwrap();
    let data = windows_setup(profile.ip, &profile.root).unwrap();
    let script = std::str::from_utf8(&data).unwrap();
    // Exercise cmd.exe quoting and Windows PowerShell with an in-memory collection.
    // Refuse to run if the test double no longer replaces the real store or launch.
    let probe = script
        .replace(
            "[Security.Cryptography.X509Certificates.X509Store]::new('Root', 'CurrentUser')",
            "[Security.Cryptography.X509Certificates.X509Certificate2Collection]::new()",
        )
        .replace("$store.Open('ReadWrite');", "")
        .replace("$store.Certificates.Contains", "$store.Contains")
        .replace("$store.Close()", "$store.Clear()")
        .replace("Start-Process -FilePath", "Write-Output");
    assert!(!probe.contains("X509Store") && !probe.contains("Start-Process"));
    let dir = tempfile::tempdir().unwrap();
    let run = |script: &str, expected_error: Option<&str>| {
        let success = expected_error.is_none();
        std::fs::write(dir.path().join("check.cmd"), script).unwrap();
        let output = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "check.cmd"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stdout);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.success(), success, "{log} {errors}");
        if let Some(reason) = expected_error {
            assert!(log.contains(reason), "Expected {reason}. stdout: {log:?}, stderr: {errors:?}");
        }
        assert_eq!(
            log.contains("https://10.0.0.7:43621/#windows-setup"),
            success,
            "Setup probe exited with {}. stdout: {log:?}, stderr: {errors:?}",
            output.status
        );
    };
    run(&probe, None);
    // A crashed child returns a negative Windows status, which ERRORLEVEL 1 misses.
    let (_, tail) = probe.split_once("if errorlevel 1 goto failed").unwrap();
    let interrupted = format!("@echo off\r\ncmd.exe /d /c exit /b -1\r\nif errorlevel 1 goto failed{tail}");
    run(&interrupted, Some("Windows setup did not finish"));
    run(
        &probe.replace(&profile.fingerprint(), &"0".repeat(64)),
        Some("Certificate checksum mismatch."),
    );
    run(
        &probe.replace("10.0.0.7", "10.0.0.8"),
        Some("Invalid LinkedVault home certificate."),
    );
    run(
        &probe.replace("$store.Add($cert);", "throw 'Cancelled';"),
        Some("Setup stopped. Cancelled"),
    );
    let repeated = probe
        .replacen(
            "if (!$store.Contains($cert))",
            "$null = $store.Add($cert); if (!$store.Contains($cert))",
            1,
        )
        .replace(
            "      $store.Add($cert);",
            "      throw 'Already installed';",
        );
    assert!(repeated.contains("throw 'Already installed'"));
    run(&repeated, None);
}

#[test]
fn legacy_invites_and_saved_permissions_do_not_gain_downloads() {
    let legacy: Change = serde_json::from_value(json!({"action":"invite"})).unwrap();
    assert!(matches!(legacy, Change::Invite { full: false }));
    let stored: Permissions = serde_json::from_value(json!({
        "newspapers":true, "progress":false, "layout":false, "courses":true,
        "videos":false, "clippings":false
    }))
    .unwrap();
    assert!(stored.courses && !stored.progress && !stored.files && !stored.downloads);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn setup_download_is_temporary_and_isolated_from_pairing_and_the_library() {
    let (_dir, app, _) = fixture();
    let handle = app.handle();
    let browser = app.state::<Browser>();
    let change = |action| manage(handle, action).unwrap();
    assert!(manage(handle, Change::ShareSetup).is_err());
    let adapter = Adapter {
        ip: Ipv4Addr::LOCALHOST,
        mask: Ipv4Addr::BROADCAST,
        name: "test".into(),
    };
    let (origin, bytes) = {
        let mut net = browser.network.lock().unwrap();
        net.listen(handle.clone(), &adapter, 0, &profile_path(handle))
            .unwrap();
        // Keep the socket on loopback. Only the exported fixture uses a LAN address.
        let profile = Profile::new(Ipv4Addr::new(192, 168, 1, 9)).unwrap();
        let bytes = windows_setup(profile.ip, &profile.root).unwrap();
        net.profile = Some(profile);
        (
            net.running
                .as_ref()
                .unwrap()
                .origin
                .replace("https:", "http:"),
            bytes,
        )
    };
    let client = Client::builder().no_proxy().build().unwrap();
    let get = || client.get(&origin);
    assert!(get().send().await.is_err());
    let shared = change(Change::ShareSetup);
    assert!(shared.setup_until.unwrap() > now());
    assert_eq!(
        shared.setup_sha256.unwrap(),
        format!("{:X}", Sha256::digest(&bytes))
    );
    let file = get().header("Sec-Fetch-Site", "none").send().await.unwrap();
    assert_eq!(file.status(), 200);
    assert_eq!(file.headers()["cache-control"], "no-store");
    assert_eq!(
        file.headers()["content-disposition"],
        "attachment; filename=\"LinkedVault-Setup.cmd\""
    );
    assert!(!file.headers().contains_key("set-cookie"));
    assert_eq!(file.bytes().await.unwrap(), bytes);
    for request in [
        client.get(format!("{origin}/api/library/home")),
        client.post(format!("{origin}/api/library/pair")),
        client.get(format!("{origin}/?session=ignored")),
        get().header("Host", "other.example"),
        get().header("Origin", &origin),
        get().header("Sec-Fetch-Site", "cross-site"),
        get().header("Cookie", "test=1"),
        get().header("Authorization", "Bearer test"),
        get().body("unexpected"),
    ] {
        assert!(request.send().await.is_err());
    }
    assert!(change(Change::StopSetup).setup_until.is_none());
    assert!(get().send().await.is_err());
    change(Change::ShareSetup);
    browser
        .network
        .lock()
        .unwrap()
        .running
        .as_mut()
        .unwrap()
        .setup
        .as_mut()
        .unwrap()
        .deadline = Instant::now();
    assert!(get().send().await.is_err());
    assert!(change(Change::Status).setup_sha256.is_none());
    change(Change::ShareSetup);
    assert!(change(Change::Invite { full: true }).setup_until.is_none());
    assert!(get().send().await.is_err());
    assert!(manage(handle, Change::ShareSetup).is_err());
    change(Change::Stop);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn https_pairing_enforces_device_grants_and_durable_revocation() {
    let (_dir, app, original) = fixture();
    let handle = app.handle();
    let browser = app.state::<Browser>();
    let path = profile_path(handle);
    let change = |action| manage(handle, action).unwrap();
    assert!(change(Change::Status).origin.is_none());
    assert!(manage(handle, Change::WindowsSetup).is_err());
    assert!(!path.exists());
    for ip in [
        Ipv4Addr::LOCALHOST,
        Ipv4Addr::UNSPECIFIED,
        Ipv4Addr::new(8, 8, 8, 8),
    ] {
        assert!(manage(handle, Change::Start { ip }).is_err());
    }
    // Use the real TLS listener, but never expose the test fixture to the LAN.
    let listen = || {
        let mut net = browser.network.lock().unwrap();
        let adapter = Adapter {
            ip: Ipv4Addr::LOCALHOST,
            mask: Ipv4Addr::BROADCAST,
            name: "test".into(),
        };
        net.listen(handle.clone(), &adapter, 0, &path).unwrap();
        net.running.as_ref().unwrap().origin.clone()
    };
    let origin = listen();
    let profile = Profile::load(&path).unwrap().unwrap();
    let transport = Transport {
        tls: profile.acceptor().unwrap(),
        epoch: 1,
        ip: Ipv4Addr::new(192, 168, 1, 5),
        mask: Ipv4Addr::new(255, 255, 255, 0),
    };
    assert!(transport.accepts("192.168.1.11:443".parse().unwrap()));
    assert!(!transport.accepts("192.168.2.11:443".parse().unwrap()));
    assert!(!transport.accepts("8.8.8.8:443".parse().unwrap()));
    let api = format!("{origin}/api/library");
    let plain = Client::builder().no_proxy().build().unwrap();
    assert!(plain.get(&origin).send().await.is_err());
    assert!(plain
        .get(origin.replace("https:", "http:"))
        .send()
        .await
        .is_err());
    let client = Client::builder()
        .no_proxy()
        .add_root_certificate(reqwest::Certificate::from_der(&profile.root).unwrap())
        .build()
        .unwrap();
    let pair = |code: &str| {
        client
            .post(format!("{api}/pair"))
            .header("Origin", &origin)
            .json(&json!({"name":"Tablet","code":code,"remember":true}))
    };
    let get = |key: &str, cookie: &str| client.get(format!("{api}/{key}")).header("Cookie", cookie);
    let put = |key: &str, cookie: &str| {
        client
            .put(format!("{api}/{key}"))
            .header("Cookie", cookie)
            .header("Origin", &origin)
    };
    assert_eq!(status(client.get(format!("{api}/home"))).await, 401);
    assert_eq!(status(pair("uninvited")).await, 410);
    let invite = || change(Change::Invite { full: false }).invite.unwrap();
    let cancelled = invite();
    change(Change::Cancel);
    assert_eq!(status(pair(&cancelled.secret)).await, 410);
    let expired = invite();
    browser
        .network
        .lock()
        .unwrap()
        .running
        .as_mut()
        .unwrap()
        .invite
        .as_mut()
        .unwrap()
        .deadline = Instant::now();
    assert_eq!(status(pair(&expired.code)).await, 410);
    let locked = invite();
    for remaining in (1..5).rev() {
        assert_eq!(status(pair("incorrect")).await, 422);
        assert_eq!(change(Change::Status).invite.unwrap().attempts, remaining);
    }
    assert_eq!(status(pair("incorrect")).await, 410);
    assert!(change(Change::Status).invite.is_none());
    assert_eq!(status(pair(&locked.secret)).await, 410);
    let first = change(Change::Invite { full: true }).invite.unwrap();
    let body = json!({"name":"Tablet","code":first.code,"remember":true});
    for request in [
        client.post(format!("{api}/pair")),
        client.post(format!("{api}/pair")).header("Origin", "null"),
        client
            .post(format!("{api}/pair"))
            .header("Origin", "https://example.org"),
    ] {
        assert_eq!(status(request.json(&body)).await, 403);
    }
    assert_eq!(change(Change::Status).invite.unwrap().attempts, 5);
    let result = pair(&first.code).send().await.unwrap();
    assert_eq!(result.status(), 204);
    let cookie = result.headers()["set-cookie"].to_str().unwrap();
    for flag in ["Secure", "SameSite=Strict", "HttpOnly", "Max-Age="] {
        assert!(cookie.contains(flag));
    }
    let tablet = cookie.split(';').next().unwrap();
    assert_eq!(status(pair(&first.secret)).await, 410);
    let id = change(Change::Status).devices[0].id.clone();
    let paired = get("home", tablet)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(paired["permissions"]
        .as_object()
        .unwrap()
        .values()
        .all(|flag| flag.as_bool() == Some(true)));
    assert_eq!(status(get("downloads", tablet)).await, 200);
    change(Change::Update {
        id: id.clone(),
        permissions: Permissions::default(),
    });
    assert_eq!(status(get("downloads", tablet)).await, 403);
    let save = || put("editions/issue/progress", tablet).json(&json!({"pageId":"issue-A01"}));
    assert_eq!(status(save()).await, 200);
    let layout = || put("sections", tablet).json(&json!({"sections":["newspapers"]}));
    assert_eq!(status(layout()).await, 403);
    let image = "editions/issue/pages/issue-A01?v=1";
    assert_eq!(
        get(image, tablet)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap(),
        original
    );
    let temporary = client
        .post(format!("{api}/pair"))
        .header("Origin", &origin)
        .json(&json!({"name":"Guest","code":invite().code,"remember":false}))
        .send()
        .await
        .unwrap();
    let session = temporary.headers()["set-cookie"].to_str().unwrap();
    assert!(!session.contains("Max-Age"));
    let guest = session.split(';').next().unwrap();
    let session_home = get("home", guest)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(session_home.get("offline").is_none());
    {
        let mut net = browser.network.lock().unwrap();
        let profile = net.profile.as_mut().unwrap();
        assert!(profile.commit(&path.join("invalid"), Vec::new()).is_err());
        let guest = &mut profile.devices[1].device;
        assert!(guest.expires <= now() + 8 * 3600);
        guest.expires = now();
    }
    assert_eq!(status(get("home", guest)).await, 401);
    let second = invite();
    assert!(second.qr.starts_with("data:image/svg+xml;base64,"));
    let elevated = client
        .post(format!("{api}/pair"))
        .header("Origin", &origin)
        .json(&json!({"name":"Phone","code":second.secret,"remember":true,"full":true}));
    assert_eq!(status(elevated).await, 400);
    let response = pair(&second.secret).send().await.unwrap();
    let phone = response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    assert_eq!(status(pair(&second.code)).await, 410);
    let update = |permissions| {
        change(Change::Update {
            id: id.clone(),
            permissions,
        })
    };
    let folder = json!({"name":"Field notes","parent":null,"any":false,"rules":[{"field":"progress","value":"unstarted"}]});
    let create_folder =
        || put("collections", tablet).json(&json!({"action":"create","collection":folder}));
    assert_eq!(status(get("collections", tablet)).await, 403);
    assert_eq!(status(create_folder()).await, 403);
    update(Permissions {
        collections: true,
        progress: false,
        layout: true,
        ..Default::default()
    });
    assert_eq!(status(save()).await, 403);
    assert_eq!(status(layout()).await, 204);
    assert_eq!(status(create_folder()).await, 403);
    assert_eq!(status(get("collections", tablet)).await, 200);
    update(Permissions {
        collections: true,
        manage_collections: true,
        progress: false,
        layout: true,
        ..Default::default()
    });
    let catalog = create_folder()
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(catalog["collections"][0], folder);
    assert!(catalog["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["kind"] == "newspaper"
            && row["position"].is_null()
            && row["matches"] == json!([])));
    assert_eq!(status(create_folder()).await, 409);
    assert_eq!(
        status(
            put("collections", tablet)
                .json(&json!({"action":"assign","kind":"youtube","id":"video1",
        "before":{"tags":[],"collections":[]},"labels":{"tags":["x"],"collections":[]}}))
        )
        .await,
        409
    );
    let home = get("home", tablet)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(home["items"][0]["position"].is_null());
    assert_eq!(home["offline"]["name"], "Tablet");
    assert_eq!(status(get("editions/issue/sync", tablet)).await, 403);
    assert_eq!(
        status(put("editions/issue/sync", tablet).json(&json!({}))).await,
        403
    );
    update(Permissions {
        newspapers: false,
        courses: true,
        ..Default::default()
    });
    for route in ["editions/issue/cover", "editions/issue/pages", image] {
        assert_eq!(status(get(route, tablet)).await, 403);
        assert_eq!(status(get(route, phone)).await, 200);
    }
    let limited_pages = get("editions/issue/pages", phone)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!limited_pages.contains("City desk"));
    let limited = get("home", tablet)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(limited.get("offline").is_none());
    assert_eq!(limited["permissions"]["paperNotes"], false);
    assert_eq!(limited["permissions"]["saveOcr"], false);
    assert_eq!(limited["permissions"]["mediaNotes"], false);
    assert_eq!(limited["permissions"]["clippingNotes"], false);
    assert!(limited["items"].as_array().unwrap().is_empty());
    assert_eq!(status(save()).await, 403);
    assert_eq!(
        status(put("sections", phone).json(&json!({"sections":["videos"]}))).await,
        403
    );

    let _video = super::super::tests::media_fixture(
        &app.state::<super::super::DatabaseWriter>(),
        _dir.path(),
    );
    let full = Permissions {
        media_notes: true,
        books: true,
        annotations: true,
        paper_notes: true,
        save_ocr: true,
        files: true,
        search_content: true,
        collections: true,
        manage_collections: true,
        create_clippings: true,
        courses: true,
        videos: true,
        playback: true,
        downloads: true,
        ..Default::default()
    };
    let create = |cookie: &str, page: &str, version: i64, tag: &str| {
        client.post(format!("{api}/editions/issue/clippings"))
            .header("Cookie",cookie).header("Origin",&origin)
            .json(&json!({"pageId":page,"expectedMediaVersion":version,
                "operationId":"89c9c99e-3472-4677-a618-e007ddbdbb41",
                "rect":{"x":0.1,"y":0.1,"width":0.5,"height":0.5},
                "annotation":{"noteMarkdown":"Study this article","tags":[tag,"News"],"collections":["Reading","Research"]}}))
    };
    assert_eq!(status(create(phone, "issue-A01", 1, "news")).await, 403);
    update(Permissions {
        create_clippings: true,
        progress: false,
        ..Default::default()
    });
    assert_eq!(status(create(tablet, "other-A01", 1, "news")).await, 404);
    assert_eq!(status(create(tablet, "issue-A01", 2, "news")).await, 422);
    assert_eq!(status(create(tablet, "issue-A01", 1, "")).await, 422);
    for _ in 0..2 {
        let response = create(tablet, "issue-A01", 1, "news").send().await.unwrap();
        assert_eq!(
            response.json::<Value>().await.unwrap(),
            json!({"saved":true})
        );
    }
    let service = app.state::<super::super::ClippingService>().inner().clone();
    let detail = tokio::task::spawn_blocking(move || {
        use crate::newspaper::clipping_models::{ClippingLabel, GetNewspaperClippingsPageRequest};
        let filtered = |label| {
            service
                .list_page(GetNewspaperClippingsPageRequest {
                    label: Some(label),
                    query: String::new(),
                    sort: "updated_desc".into(),
                    offset: 0,
                    limit: 50,
                })
                .unwrap()
        };
        let page = filtered(ClippingLabel::Collection("Research".into()));
        assert_eq!(page.total, 1);
        assert_eq!(page.labels.len(), 3);
        assert_eq!(filtered(ClippingLabel::Tag("NEWS".into())).total, 1);
        assert_eq!(filtered(ClippingLabel::Tag("Research".into())).total, 0);
        service.detail_response("89c9c99e-3472-4677-a618-e007ddbdbb41")
    })
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    assert_eq!(detail.note_markdown, "Study this article");
    assert_eq!(detail.tags, ["news"]);
    assert_eq!(detail.collections, ["Reading", "Research"]);
    assert_eq!(detail.revision, 1);
    let endpoint = format!("{api}/search");
    let query = |cookie: &str, term: &str| {
        client
            .post(&endpoint)
            .header("Cookie", cookie)
            .header("Origin", &origin)
            .json(&json!({"query":term}))
    };
    let search = |cookie: &str, term: &str| {
        let request = query(cookie, term);
        async move {
            let page = request
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            assert!(!page.to_string().contains("private-"));
            page["hits"].clone()
        }
    };
    assert_eq!(
        status(
            client
                .post(&endpoint)
                .header("Cookie", tablet)
                .json(&json!({"query":"news"}))
        )
        .await,
        403
    );
    assert_eq!(status(query(tablet, "  ")).await, 400);
    assert_eq!(search(phone, "A02").await, json!([]));
    let notebook = || async {
        get("notebook", tablet)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    update(Permissions {
        clippings: true,
        courses: true,
        ..Default::default()
    });
    assert_eq!(search(tablet, "Study this").await, json!([]));
    assert!(!notebook().await.to_string().contains("Study this article"));
    update(Permissions {
        clippings: true,
        clipping_notes: true,
        courses: true,
        ..Default::default()
    });
    let clips = notebook().await.to_string();
    assert!(clips.contains("Study this article"));
    assert!(!clips.contains("Research"));
    assert_eq!(search(tablet, "Ocean").await, json!([]));
    assert_eq!(search(tablet, "Typography").await[0]["source"], "Title");
    update(Permissions {
        search_content: true,
        ..Default::default()
    });
    assert_eq!(search(tablet, "Study this").await, json!([]));
    assert_eq!(search(tablet, "Ocean").await, json!([]));
    assert_eq!(
        search(tablet, "A02").await[0]["item"]["target"],
        "issue-A02"
    );
    update(Permissions {
        search_content: true,
        clippings: true,
        courses: true,
        ..Default::default()
    });
    assert_eq!(
        search(tablet, "Study this").await[0]["source"],
        "Clipping note"
    );
    assert_eq!(search(tablet, "Research").await, json!([]));
    assert_eq!(
        search(tablet, "Ocean typography").await[0]["item"]["kind"],
        "coursera"
    );
    assert_eq!(
        search(tablet, "Welcome").await[0]["item"]["target"],
        "start"
    );
    assert_eq!(
        search(tablet, "Kerning").await[0]["item"]["id"],
        "typography"
    );
    std::fs::remove_file(_dir.path().join("Study.md")).unwrap();
    assert_eq!(search(tablet, "Kerning").await, json!([]));
    update(Permissions {
        clippings: true,
        collections: true,
        manage_collections: true,
        ..Default::default()
    });
    let organize = |tags: Value| {
        put("collections", tablet).json(&json!({
            "action":"assign", "id":"89c9c99e-3472-4677-a618-e007ddbdbb41","kind":"clipping",
            "before":{"tags":["news"],"collections":["Reading","Research"]},
            "labels":{"tags":tags,"collections":["Field notes"]}
        }))
    };
    let updated = organize(json!(["City"]))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(!updated.to_string().contains("Study this article"));
    let clip = updated["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["kind"] == "clipping")
        .unwrap();
    assert_eq!(
        clip["labels"],
        json!({"tags":["City"],"collections":["Field notes"]})
    );
    assert_eq!(status(organize(json!(["Stale"]))).await, 409);
    assert_eq!(status(get("collections", phone)).await, 403);
    let post = |cookie: &str, body: Value| {
        client
            .post(format!("{api}/downloads"))
            .header("Cookie", cookie)
            .header("Origin", &origin)
            .json(&body)
    };
    assert_eq!(status(get("downloads", phone)).await, 403);
    assert_eq!(
        status(post(
            phone,
            json!({"action":"add","url":"https://www.linkedin.com/learning/layout"})
        ))
        .await,
        403
    );
    assert_eq!(status(get("play/coursera/Y28", tablet)).await, 403);
    // A separate, explicitly selected folder has its own visibility boundary.
    let selected = tempfile::tempdir().unwrap();
    let folder = selected.path();
    book_fixtures(folder);
    if std::env::var_os("LINKVAULT_PAIRING_SMOKE").is_some() {
        let image = _dir.path().join("page.png");
        let pdf = folder.join("Clarity.pdf");
        assert!(
            tokio::task::spawn_blocking(move || std::process::Command::new("node")
                .arg("../scripts/ocr-fixture.mjs")
                .arg(image)
                .arg(pdf)
                .status()
                .unwrap())
            .await
            .unwrap()
            .success()
        );
    }
    std::fs::write(folder.join("Review.md"), "Bookbinding with linen").unwrap();
    std::fs::write(folder.join("001.md"), "unidentified").unwrap();
    if let Some(clip) = std::env::var_os("LIBRARY_TEST_CLIP") {
        std::fs::copy(clip, folder.join("Printing.mp4")).unwrap();
    } else {
        std::fs::write(folder.join("Printing.mp4"), "12345678").unwrap();
    }
    use crate::app::library::discovery::{manage as sources, Change as Action};
    let db_path = _dir.path().join("test.db");
    let writer = app.state::<super::super::DatabaseWriter>();
    let apply = |change| sources(&db_path, &writer, change, || Some(folder.to_owned())).unwrap();
    apply(Action::Add {
        recursive: false,
        automatic: true,
        startup: false,
    });
    let share = |shared| {
        apply(Action::Configure {
            id: 1,
            recursive: false,
            automatic: true,
            startup: false,
            shared,
        })
    };
    update(full);
    assert_eq!(search(tablet, "Bookbinding").await, json!([]));
    share(true);
    let hits = search(tablet, "Bookbinding").await;
    let doc = hits[0]["item"]["id"].as_str().unwrap();
    let read = format!("files/{doc}");
    assert_eq!(
        get(&read, tablet)
            .send()
            .await
            .unwrap()
            .json::<String>()
            .await
            .unwrap(),
        "Bookbinding with linen"
    );
    assert_eq!(status(get(&read, phone)).await, 403);
    assert_eq!(search(tablet, "unidentified").await, json!([]));
    let books = search(tablet, "Atlas.pdf").await;
    let book_id = books[0]["item"]["id"].as_str().unwrap();
    let book = format!("books/{book_id}");
    let places = format!("{book}/places");
    let notes = format!("{book}/annotations");
    let ocr = |cookie: &str, source: &Value, save: Value| {
        client
            .post(format!("{api}/ocr"))
            .header("Cookie", cookie)
            .header("Origin", &origin)
            .json(&json!({"source":source,"save":save}))
    };
    let pdf_page = json!({"kind":"pdf","id":book_id,"digest":book_id,"page":2});
    let paper_page = json!({"kind":"newspaper","id":"issue","pageId":"issue-A02","version":1});
    let sample = json!({"language":"chi_tra","text":"圖書館事典"});
    assert_eq!(status(ocr(phone, &paper_page, Value::Null)).await, 403);
    assert_eq!(status(ocr(phone, &pdf_page, sample.clone())).await, 403);
    let mut changed = pdf_page.clone();
    changed["digest"] = json!("wrong");
    assert_eq!(status(ocr(tablet, &changed, sample.clone())).await, 400);
    changed = paper_page.clone();
    changed["version"] = json!(2);
    assert_eq!(status(ocr(tablet, &changed, sample.clone())).await, 400);
    changed["version"] = json!(1);
    changed["id"] = json!("other");
    assert_eq!(status(ocr(tablet, &changed, sample.clone())).await, 400);
    assert_eq!(
        status(ocr(
            tablet,
            &pdf_page,
            json!({"language":"eng","text":"x".repeat(100000)})
        ))
        .await,
        400
    );
    for page in [&pdf_page, &paper_page] {
        assert_eq!(status(ocr(tablet, page, sample.clone())).await, 200);
        assert_eq!(
            ocr(tablet, page, Value::Null)
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap(),
            sample
        );
    }
    let hits = search(tablet, "圖書館事典").await;
    let targets: Vec<_> = hits
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["item"]["target"].as_str().unwrap())
        .collect();
    assert_eq!(targets.len(), 2);
    assert!(targets.contains(&"ocr:2") && targets.contains(&"ocr:issue-A02"));
    update(Permissions {
        save_ocr: false,
        paper_notes: false,
        ..full
    });
    assert_eq!(status(ocr(tablet, &pdf_page, sample.clone())).await, 403);
    assert_eq!(status(ocr(tablet, &pdf_page, Value::Null)).await, 200);
    assert_eq!(
        status(get("books/paper-issue/annotations", tablet)).await,
        403
    );
    update(Permissions {
        search_content: false,
        ..full
    });
    assert_eq!(status(ocr(tablet, &paper_page, Value::Null)).await, 403);
    assert_eq!(search(tablet, "圖書館事典").await, json!([]));
    update(Permissions {
        files: false,
        books: false,
        annotations: false,
        ..full
    });
    assert_eq!(status(ocr(tablet, &pdf_page, Value::Null)).await, 403);
    assert_eq!(status(ocr(tablet, &paper_page, Value::Null)).await, 200);
    assert_eq!(
        search(tablet, "圖書館事典").await.as_array().unwrap().len(),
        1
    );
    // Newspaper text marks need their own grant and a page in the named issue.
    let paper_notes = "books/paper-issue/annotations";
    let mut mark = json!({"id":"55555555-5555-4555-8555-555555555555","before":null,
        "previous":{"tags":[],"collections":[]},"next":{"labels":{"tags":[],"collections":[]},"body":{
        "id":"55555555-5555-4555-8555-555555555555","revision":"66666666-6666-4666-8666-666666666666",
        "kind":"clip","place":{"position":2,"block":0,"offset":0},"ocr":true,"pageId":"unknown",
        "start":0,"quote":"圖書館","noteMarkdown":"Paper-only excerpt","image":null}}});
    assert_eq!(status(put(paper_notes, tablet).json(&mark)).await, 400);
    mark["next"]["body"]["pageId"] = json!("issue-A02");
    assert_eq!(status(put(paper_notes, tablet).json(&mark)).await, 200);
    assert!(notebook().await.to_string().contains("Paper-only excerpt"));
    assert!(!search(tablet, "Paper-only excerpt")
        .await
        .as_array()
        .unwrap()
        .is_empty());
    update(Permissions {
        paper_notes: false,
        ..full
    });
    assert_eq!(status(put(paper_notes, tablet).json(&mark)).await, 403);
    assert!(!notebook().await.to_string().contains("Paper-only excerpt"));
    assert_eq!(search(tablet, "Paper-only excerpt").await, json!([]));
    update(full);
    assert_eq!(status(put(&notes, tablet).json(&mark)).await, 400);
    mark["before"] = mark["next"]["body"]["revision"].clone();
    mark["next"] = Value::Null;
    assert_eq!(status(put(paper_notes, tablet).json(&mark)).await, 200);
    let note_id = "11111111-1111-4111-8111-111111111111";
    let revision = "22222222-2222-4222-8222-222222222222";
    let empty = json!({"tags":[],"collections":[]});
    let labels = json!({"tags":["Print"],"collections":["Proofs"]});
    let mut note = json!({"id":note_id,"before":null,"previous":empty,"next":{"labels":labels,"body":{
        "id":note_id,"revision":revision,"kind":"highlight","place":{"position":1,"block":0,"offset":0},
        "start":0,"quote":"Atlas","noteMarkdown":"Independent proof","image":null}}});
    assert_eq!(status(get(&notes, phone)).await, 403);
    update(Permissions {
        annotations: false,
        ..full
    });
    assert_eq!(status(get(&notes, tablet)).await, 403);
    assert_eq!(status(put(&notes, tablet).json(&note)).await, 403);
    update(Permissions {
        manage_collections: false,
        ..full
    });
    assert_eq!(status(put(&notes, tablet).json(&note)).await, 400);
    update(full);
    let list_notes = || async {
        get(&notes, tablet)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    assert_eq!(list_notes().await, json!([]));
    for _ in 0..2 {
        assert_eq!(status(put(&notes, tablet).json(&note)).await, 200);
    }
    assert_eq!(list_notes().await, json!([note["next"]]));
    let preview = notebook().await.to_string();
    assert!(preview.contains("Independent proof") && preview.contains("Proofs"));
    assert!(!preview.contains("private-path") && !preview.contains("private-url"));
    share(false);
    assert!(!notebook().await.to_string().contains("Independent proof"));
    share(true);
    assert_eq!(
        search(tablet, "Independent proof")
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    update(Permissions {
        annotations: false,
        ..full
    });
    assert_eq!(search(tablet, "Independent proof").await, json!([]));
    assert!(!notebook().await.to_string().contains("Independent proof"));
    update(full);
    note["next"]["body"]["revision"] = json!("33333333-3333-4333-8333-333333333333");
    assert_eq!(status(put(&notes, tablet).json(&note)).await, 400);
    note["before"] = json!(revision);
    note["previous"] = labels;
    note["next"]["body"]["place"]["position"] = json!(0);
    assert_eq!(status(put(&notes, tablet).json(&note)).await, 400);
    note["next"]["body"]["place"]["position"] = json!(1);
    let mut deletion = note.clone();
    deletion["next"] = Value::Null;
    for _ in 0..2 {
        assert_eq!(status(put(&notes, tablet).json(&deletion)).await, 200);
    }
    assert_eq!(status(put(&notes, tablet).json(&note)).await, 400);
    assert_eq!(list_notes().await, json!([]));
    let change_page = |n| {
        put(&places,tablet).json(&json!({"action":"progress","place":{"position":n,"block":0,"offset":0},"revision":0,"total":3}))
    };
    assert_eq!(status(get(&book, phone)).await, 403);
    assert_eq!(status(get(&format!("books/{doc}"), tablet)).await, 404);
    update(Permissions {
        newspapers: false,
        ..full
    });
    let books_only = get("home", tablet)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(books_only["offline"]["name"], "Tablet");
    assert_eq!(status(get("editions/issue/pages", tablet)).await, 403);
    assert_eq!(status(get(&book, tablet)).await, 200);
    assert_eq!(status(get(&places, tablet)).await, 200);
    assert_eq!(status(change_page(4)).await, 400);
    update(Permissions {
        books: false,
        ..full
    });
    assert_eq!(status(get(&book, tablet)).await, 403);
    assert_eq!(status(change_page(1)).await, 403);
    update(Permissions {
        progress: false,
        ..full
    });
    assert_eq!(status(get(&book, tablet)).await, 200);
    assert_eq!(status(get(&places, tablet)).await, 403);
    assert_eq!(status(change_page(1)).await, 403);
    update(full);
    let printing = search(tablet, "Printing.mp4").await;
    let file = printing[0]["item"]["id"].as_str().unwrap();
    update(Permissions {
        files: false,
        ..full
    });
    assert_eq!(search(tablet, "Bookbinding").await, json!([]));
    assert_eq!(status(get(&read, tablet)).await, 403);
    update(full);
    share(false);
    assert_eq!(status(ocr(tablet, &pdf_page, Value::Null)).await, 400);
    assert_eq!(
        search(tablet, "圖書館事典").await.as_array().unwrap().len(),
        1
    );
    assert_eq!(status(get(&book, tablet)).await, 404);
    assert_ne!(status(get(&notes, tablet)).await, 200);
    assert_ne!(status(change_page(1)).await, 200);
    assert_eq!(status(get(&read, tablet)).await, 404);
    share(true);
    for (kind, key) in [
        ("file", file),
        ("youtube", "run-1"),
        ("coursera", "co"),
        ("linkedin", "typography"),
    ] {
        let route = format!("play/{kind}/{}", URL_SAFE_NO_PAD.encode(key));
        let list = || get(&route, tablet);
        let tracks = list().send().await.unwrap().json::<Value>().await.unwrap();
        let first = &tracks["tracks"][0];
        let mut cue = json!({
            "moment":{"kind":kind,"source":key,"track":"unknown","at":3200},
            "before":null,"note":"First example"
        });
        let write = |body: &Value| put("notebook", tablet).json(body);
        assert_eq!(status(write(&cue)).await, 400);
        cue["moment"]["track"] = first["id"].clone();
        assert_eq!(status(put("notebook", phone).json(&cue)).await, 403);
        for _ in 0..2 {
            assert_eq!(status(write(&cue)).await, 200);
        }
        let all = notebook().await;
        let saved: Vec<_> = all
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["at"] == 3200)
            .collect();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0]["item"]["target"], first["id"]);
        assert_eq!(saved[0]["note"], "First example");
        assert_eq!(
            list().send().await.unwrap().json::<Value>().await.unwrap(),
            tracks
        );
        update(Permissions {
            media_notes: false,
            ..full
        });
        assert!(!notebook().await.to_string().contains("First example"));
        assert_eq!(status(write(&cue)).await, 403);
        update(full);
        cue["note"] = json!("Revised");
        assert_eq!(status(write(&cue)).await, 400);
        cue["before"] = json!("First example");
        assert_eq!(status(write(&cue)).await, 200);
        cue["before"] = json!("Revised");
        cue["note"] = Value::Null;
        assert_eq!(status(write(&cue)).await, 200);
        assert!(!notebook().await.to_string().contains("Revised"));
        let stream = first["src"]
            .as_str()
            .unwrap()
            .strip_prefix("/api/library/")
            .unwrap();
        assert_eq!(status(get(stream, phone)).await, 403);
        let part = get(stream, tablet)
            .header("Range", "bytes=2-4")
            .send()
            .await
            .unwrap();
        assert_eq!(part.status(), 206);
        assert_eq!(part.headers()["cache-control"], "no-store");
        assert!(!part.headers().contains_key("access-control-allow-origin"));
        assert_eq!(part.bytes().await.unwrap().len(), 3);
        assert_eq!(
            status(get(stream, tablet).header("Range", "bytes=999999999-")).await,
            416
        );
        let save =
            |id: &Value| put(&route, tablet).json(&json!({"id":id,"position":6.5,"duration":45}));
        assert_ne!(status(save(&json!("invalid"))).await, 200);
        assert_eq!(status(save(&first["id"])).await, 200);
        let updated = list().send().await.unwrap().json::<Value>().await.unwrap();
        assert_eq!(updated["tracks"][0]["position"], 6.5);
        update(Permissions {
            progress: false,
            ..full
        });
        assert_eq!(status(save(&first["id"])).await, 403);
        let hidden = list().send().await.unwrap().json::<Value>().await.unwrap();
        assert_eq!(hidden["tracks"][0]["position"], 0.0);
        assert!(hidden["resume"].is_null());
        update(Permissions {
            playback: false,
            ..full
        });
        assert_eq!(status(get(stream, tablet)).await, 403);
        update(full);
    }
    let url = "https://www.linkedin.com/learning/design-systems";
    for bad in [
        json!({"action":"add","url":url,"outputDir":"other"}),
        json!({"action":"add","url":"https://www.linkedin.com.example.org/learning/layout"}),
        json!({"action":"add","url":"file:///private"}),
    ] {
        assert_eq!(status(post(tablet, bad)).await, 400);
    }
    assert_eq!(
        status(post(tablet, json!({"action":"add","url":url}))).await,
        200
    );
    let jobs = || get("downloads", tablet);
    for (state, command) in [
        ("queued", "pause"),
        ("paused", "resume"),
        ("queued", "cancel"),
    ] {
        let data = jobs().send().await.unwrap().json::<Value>().await.unwrap();
        assert!(!data.to_string().contains("private-"));
        assert!(!data.to_string().contains("outputDir"));
        let job = &data["jobs"][0];
        assert_eq!(job["state"], state);
        assert_eq!(job["title"], "design-systems");
        let change = json!({"action":"change","id":job["id"],"provider":"linkedin","state":state,"command":command,"revision":job["revision"]});
        assert_eq!(status(post(tablet, change.clone())).await, 200);
        assert_eq!(status(post(tablet, change)).await, 409);
    }
    assert_eq!(status(layout()).await, 403);

    for url in [
        "https://www.coursera.org/learn/visual-design",
        "https://ep.worldjournal.com/NY/2026-07-21",
    ] {
        assert_eq!(
            status(post(tablet, json!({"action":"add","url":url}))).await,
            200,
            "{url}"
        );
    }
    let data = jobs().send().await.unwrap().json::<Value>().await.unwrap();
    for provider in ["coursera", "newspaper"] {
        let job = data["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["provider"] == provider && j["state"] == "queued")
            .unwrap();
        assert_eq!(
            status(post(
                tablet,
                json!({"action":"change","id":job["id"],"provider":provider,"state":"queued",
            "command":"pause","revision":job["revision"]})
            ))
            .await,
            200
        );
    }

    if std::env::var_os("LINKVAULT_PAIRING_SMOKE").is_some() {
        let invite = invite();
        let url = format!("{origin}/#pair={}", invite.secret);
        let test_cookie = tablet.to_owned();
        let viewer = phone.to_owned();
        let viewer_id = change(Change::Status)
            .devices
            .into_iter()
            .find(|device| device.id != id)
            .unwrap()
            .id;
        change(Change::Update {
            id: viewer_id,
            permissions: Permissions {
                downloads: false,
                clippings: true,
                clipping_notes: true,
                ..full
            },
        });
        let cert = STANDARD.encode(&profile.cert);
        let qr = path.with_extension("svg");
        std::fs::write(
            &qr,
            STANDARD
                .decode(invite.qr.split_once(',').unwrap().1)
                .unwrap(),
        )
        .unwrap();
        assert!(
            tokio::task::spawn_blocking(move || std::process::Command::new("node")
                .arg("../scripts/verify-library-pairing.mjs")
                .env("LIBRARY_TEST_URL", url)
                .env("LIBRARY_TEST_CERT", cert)
                .env("LIBRARY_TEST_DEVICE", test_cookie)
                .env("LIBRARY_TEST_VIEWER", viewer)
                .env("LIBRARY_TEST_QR", qr)
                .status()
                .unwrap())
            .await
            .unwrap()
            .success()
        );
    }

    change(Change::Stop);
    assert!(get("home", phone).send().await.is_err());
    *browser.network.lock().unwrap() = Network::default();
    assert!(change(Change::Status).devices.len() >= 2);
    let resumed = listen();
    let home = |cookie: &str| {
        client
            .get(format!("{resumed}/api/library/home"))
            .header("Cookie", cookie)
    };
    let restored = home(phone)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(restored["permissions"]["downloads"], false);
    assert_eq!(status(home(tablet)).await, 200);
    change(Change::Revoke { id: id.clone() });
    assert_eq!(status(home(tablet)).await, 401);
    assert_eq!(status(home(phone)).await, 200);
    change(Change::Stop);
    let loaded = Profile::load(&path).unwrap().unwrap();
    assert!(loaded.devices.iter().all(|c| c.device.id != id));
    assert!(!String::from_utf8_lossy(&std::fs::read(&path).unwrap()).contains("Tablet"));
    app.state::<super::super::DatabaseWriter>()
        .shutdown()
        .unwrap();
}

fn book_fixtures(folder: &std::path::Path) {
    use lopdf::{dictionary, Document, Stream};
    use std::io::{Cursor, Write};
    let mut doc = Document::with_version("1.5");
    let pages = doc.new_object_id();
    let font =
        doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Courier"});
    let mut kids = Vec::new();
    for n in 1..=3 {
        let stream = doc.add_object(Stream::new(
            dictionary! {},
            format!("BT /F1 26 Tf 40 580 Td (Atlas - page {n}) Tj ET").into_bytes(),
        ));
        let page = doc.add_object(
            dictionary! {"Type"=>"Page","Parent"=>pages,"Contents"=>stream,
            "MediaBox"=>vec![0.into(),0.into(),480.into(),680.into()],
            "Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>font}}},
        );
        kids.push(page.into());
    }
    doc.objects.insert(
        pages,
        dictionary! {"Type"=>"Pages","Kids"=>kids,"Count"=>3}.into(),
    );
    let catalog = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages});
    doc.trailer.set("Root", catalog);
    doc.save(folder.join("Atlas.pdf")).unwrap();
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let first=format!("<html><body><h1>Morning edition</h1><script>window.badBook=true</script><img src='https://invalid.example/pixel'/>{}</body></html>",
        (0..64).map(|n|format!("<p>Passage {n}. Type was set by hand in the composing room. The first proof went to the editor at dawn.</p>")).collect::<String>());
    for (name,text) in [
        ("mimetype","application/epub+zip"),
        ("META-INF/container.xml","<container><rootfiles><rootfile full-path='OPS/content.opf'/></rootfiles></container>"),
        ("OPS/content.opf","<package><manifest><item id='b' href='second.xhtml' media-type='application/xhtml+xml'/><item id='a' href='first.xhtml' media-type='application/xhtml+xml'/></manifest><spine><itemref idref='a'/><itemref idref='b'/></spine></package>"),
        ("OPS/first.xhtml",first.as_str()),
        ("OPS/second.xhtml","<html><body><h1>The night shift</h1><p>At midnight the presses began to turn.</p></body></html>")
    ]{
        zip.start_file(name,zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    std::fs::write(
        folder.join("Dispatches.epub"),
        zip.finish().unwrap().into_inner(),
    )
    .unwrap();
}
