# Code signing policy

LinkedVault is seeking Windows code signing through SignPath Foundation.
The [v0.2.30 Windows installer](https://github.com/Howard-Starfield/LinkVault-Linkedin-Learning-Courses-Downloader/releases/tag/v0.2.30) is unsigned in Windows.
The Tauri updater checks a separate signature. That signature does not identify a publisher to Windows.

The following attribution will apply to releases signed through the program after approval.

> Free code signing provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

## Who reviews and approves releases

[Howard-Starfield](https://github.com/Howard-Starfield) is the sole committer, reviewer and signing approver.
The maintainer reviews outside contributions, dependency updates, installer scripts and workflow changes before merging.
Anyone with signing responsibilities must use MFA on GitHub and SignPath and follow the [Foundation's Code of Conduct](https://signpath.org/terms).

## Requirements for a SignPath release

1. Review the source commit and version tag. Verify the [GitHub Actions build](.github/workflows/release.yml) came from that commit in this repository. Reject local uploads, forks, pull request builds and failed runs.
2. Check the artifact, product name **LinkedVault** and matching product versions against the release tag. Restrict signing to the project's Windows application and installer. Third-party media helpers are outside this request.
3. Require a verified build origin and manual approval for each signing request. The maintainer checks the exact artifact and request before approving.
4. Verify the resulting Authenticode signatures, Foundation publisher and timestamps. Generate the updater signature and metadata from the final installer. Test installation and updates before publishing, then link this policy and the [privacy policy](PRIVACY.md) in the release notes.

The current workflow publishes Tauri updates. Windows signing and pre-publication approval still need integration before the first SignPath release.

## Check an installer

In File Explorer, right-click the installer, open **Properties** and inspect **Digital Signatures**.
For a release advertised as signed through the Foundation, verify the signer and Windows signature status before installation.
If the signature is missing, invalid or unexpected, stop and follow the [security reporting instructions](SECURITY.md).
