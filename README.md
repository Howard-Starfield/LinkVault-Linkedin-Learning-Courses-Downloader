# LinkedVault

Keep courses, videos and newspapers on your Windows PC. Save lessons with their transcripts and exercises, read downloaded editions offline, and keep notes beside the articles you clip.

[**Download for Windows**](https://github.com/Howard-Starfield/LinkVault-Linkedin-Learning-Courses-Downloader/releases/latest) · [All releases](https://github.com/Howard-Starfield/LinkVault-Linkedin-Learning-Courses-Downloader/releases) · [Report a problem](https://github.com/Howard-Starfield/LinkVault-Linkedin-Learning-Courses-Downloader/issues) · [Build from source](docs/DEVELOPMENT.md)

LinkedVault is seeking free Windows code signing through [SignPath Foundation](https://signpath.org/). See the [Code signing policy](CODE_SIGNING.md) and [Privacy policy](PRIVACY.md).

## Start here

1. Download the Windows x64 setup executable from the latest release. The v0.2.30 installer has no Windows publisher signature. The separate `.sig` file is for the in-app updater.
2. Open LinkedVault and select a source in the sidebar. Choose a folder with room for your files.
3. Follow the guide for your source. Only save material you have permission to archive.

| Source | What you can save |
| --- | --- |
| [LinkedIn Learning](#linkedin-learning) | Courses, subtitles, exercises, quizzes and study guides when available |
| [Coursera](#coursera) | Course resources, subtitles and optional notebooks |
| [YouTube](#youtube) | Public videos, playlists and available captions |
| [World Journal](#world-journal) | Editions, page clippings and searchable notes |

The walkthroughs use a Vite preview with sample data. The Windows app handles real accounts, folder selection and file operations. The empty-queue setup shortcut is new in this preview. In v0.2.30, use the question mark beside **Session**.

## LinkedIn Learning

### Set up LinkedIn Learning

Open **LinkedIn Courses → Download LinkedIn**. Select **Open setup guide** in the empty queue or the question mark beside **Session**. Connect your own account and choose a **Save to** folder. Keep your session details out of screenshots, issue reports and chat.

![Set up LinkedIn Learning](docs/images/guides/setup.gif)

<details>
<summary>Original LinkedIn Learning session guide</summary>

[![LinkedIn Learning session guide](apps/desktop/src/assets/guide.png)](apps/desktop/src/assets/guide.png)

</details>

<details>
<summary><strong>Download a course</strong></summary>

Paste one course link per line. Select the video quality and the files to keep, then choose **Download**. Expand a running course to see the individual files, the wait between requests and overall progress.

![Download a course](docs/images/guides/courses.gif)

</details>

<details>
<summary><strong>Schedule a batch</strong></summary>

Add your courses, select **Schedule** and choose a start window. Review the spacing and confirm. Leave LinkedVault open for on-time starts. Overdue work resumes when you reopen it.

![Schedule a batch](docs/images/guides/schedule.gif)

</details>

<details>
<summary><strong>Pause and resume</strong></summary>

Pause or resume one course from its row. Use the controls above the queue to manage the whole batch. If a session expires, refresh it before choosing **Resume queue**.

![Pause and resume](docs/images/guides/queue.gif)

</details>

<details>
<summary><strong>Retry a failed course</strong></summary>

Open **Failed** and check the item. Resolve the cause before choosing **Retry**. Check your account session and destination folder first.

![Retry a failed course](docs/images/guides/retry.gif)

</details>

<details>
<summary><strong>Find a saved course</strong></summary>

Open **Completed** and select the folder icon to see files on disk. In **Download history**, select a saved course to open it.

![Find a saved course](docs/images/guides/history.gif)

</details>

## Coursera

<details>
<summary><strong>Save a Coursera course</strong></summary>

Choose **Coursera Courses → Download Coursera**. Paste a course URL or slug, choose your authentication method and set the output folder. Select a subtitle language and any extras you need. Choose **Save prefs** to reuse your choices or **Download** to begin.

![Save a Coursera course](docs/images/guides/coursera.gif)

</details>

## YouTube

<details>
<summary><strong>Save a YouTube transcript</strong></summary>

Open **YouTube → Download video**. If prompted, install the media helpers and choose a folder first. Paste a public link, select **Transcript only**, choose an available language and select **Download**. For media, choose **Video only** or **Video + transcript**. Captions vary by video.

![Save a YouTube transcript](docs/images/guides/youtube.gif)

</details>

## World Journal

<details>
<summary><strong>Download World Journal editions</strong></summary>

Choose **World Journal → Download editions**. Pick editions, dates and a folder. Select **Download** for one batch or set a time and select **Add schedule** for daily downloads.

![Download World Journal editions](docs/images/guides/editions.gif)

</details>

<details>
<summary><strong>Read and clip a newspaper page</strong></summary>

Open an edition in **Newspaper library**. Use the bottom-center page picker to turn pages or jump to a specific page. Hold and slide along the left rail to preview printed page numbers, then release to jump.

Tap the **Crop** icon at the bottom right or press **C** while the page has focus. Drag a rectangle and select **Save clipping**.

![Read and clip a newspaper page](docs/images/guides/reader.gif)

</details>

<details>
<summary><strong>Write notes on a clipping</strong></summary>

Open **Clippings**, select an article and write beside the captured image. Wait for **Saved** before leaving. Select **Back** to return to the gallery.

![Write notes on a clipping](docs/images/guides/notes.gif)

</details>

## Settings

<details>
<summary><strong>Change preferences and check for updates</strong></summary>

Open **Settings** at the bottom of the sidebar. Review the default folder and browser source. Select **Check for updates** to look for a release and **Install update** when one is available.

![Change preferences and check for updates](docs/images/guides/settings.gif)

</details>

## Privacy and responsible use

LinkedVault stores its library and notes locally. Windows protects the saved LinkedIn session. The app checks GitHub for updates on launch and contacts providers and their delivery services for online content and scheduled work. Keep your session data and archive backups private.

Only save material you have permission to keep. Account access alone does not grant permission to copy or redistribute content. Respect copyright, provider terms, access controls and rate limits. LinkedVault is independent of the listed providers.

To uninstall, back up your library, quit the app and choose **Settings → Apps → Installed apps → LinkedVault → Uninstall** in Windows. Check your chosen download folders separately.

## Help and development

For bug reports include the app version, provider and steps to reproduce the problem. Remove account details, cookies and private URLs. Use [security reporting](SECURITY.md) for sensitive issues.

[Developer guide](docs/DEVELOPMENT.md) · [Architecture](docs/architecture/README.md) · [Contributing](CONTRIBUTING.md) · [Change log](CHANGELOG.md) · [Code of conduct](CODE_OF_CONDUCT.md)

## License

The [MIT License](LICENSE) covers LinkedVault's original code. It grants no
rights to third-party content, services, trademarks or APIs.
Third-party dependencies retain their
own licenses; see [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) and the
committed npm and Cargo lockfiles for dependency-specific information.
Copyright (c) 2026 Howard Deng.
