# Library Home

Home is the desktop entry point. The four download views, histories, queue and
clipping editor keep their original owners. Navigation still passes through
`requestNavigation` so the editor can save a draft or block departure.

The browser and desktop render the same React shelves. On desktop, choose
**Home → Browser access** (the monitor icon) **→ Open in browser**. This
opens the default browser on this PC. Choose **Stop access** to disconnect
all local tabs, or quit the app. Closing a tab leaves the host running.
The two browser controls are independent and start off on every launch.

## Set up another Windows PC

1. On the host PC, go to **Home → Browser access → Home network** and
   start sharing on the trusted home adapter. Keep the host awake.
2. Choose **Share setup for 5 minutes** on the host. Type the full
   `http://` address shown there into the other PC's browser, including
   the port. This downloads `LinkedVault-Setup.cmd`. Never enter a pairing
   code on HTTP. The download is unencrypted and could be replaced in
   transit. **Before opening the script**, open PowerShell in the download
   folder and run `(Get-FileHash .\LinkedVault-Setup.cmd).Hash`. Use the
   actual filename if Windows renamed the download. Compare all 64 digits
   with the **setup file** hash on the host PC. Run only that checked file.
   If the hash differs, discard the file. If the browser blocks the download
   or you cannot verify it, use **Save Windows setup** on the host and a
   trusted USB drive instead. Leave browser and Windows protections enabled.
3. Double-click the file on the other PC. It checks the public certificate
   against its embedded SHA-256, host address, CA flag and validity dates.
   Compare the **certificate** fingerprint with **Certificate and manual
   setup** on the host. Approve Windows trust only for your own host.
   This adds a trusted root for the current Windows account. Other apps
   under that account can also trust it. Reopening the same setup skips
   an already trusted certificate and opens the HTTPS page.
4. On the host click **Pair device**. Enter the eight digits in the other
   PC's browser within five minutes. The suggested name **Windows PC**
   is editable. Choose **Pair device** and bookmark the page.

The setup file contains no private key, pairing code or device session.
Its embedded checksum detects corruption. A replaced script can also
replace its checksum, so the trusted transfer matters. No script policy
changes are needed. If your PC blocks scripts, use the manual instructions
below. Never bypass a browser certificate warning. When changing the
host address or renewing its certificate, remove the previous LinkedVault
root and export a fresh setup file.

## Pair another PC, phone or tablet manually

For one PC, use **Open in browser** and leave home sharing off. For two
PCs, use the HTTPS address shown on the host. `localhost` on the second
PC points back to that second PC.

1. Use a PC and device on the same trusted private IPv4 subnet. In **Home →
   Browser access → Home network**, select the PC’s Wi-Fi or Ethernet address
   and choose **Start sharing**. Keep Windows Firewall on. Avoid a blanket
   Public network exception. For one other PC, limit the inbound rule to
   this copy of `linkvault.exe`, its selected address and interface, TCP
   43621 and the other PC’s current IPv4 address. For multiple trusted
   devices or changing client addresses, scope the remote addresses to
   the home subnet instead. Any device there can reach the pairing
   screen. Each browser still needs a one-time invitation to read data.
   Recheck the rule after network changes. Leave router port forwarding off.
   [Windows Firewall rule options](https://learn.microsoft.com/en-us/powershell/module/netsecurity/new-netfirewallrule)
2. Choose **Export certificate**. Transfer the public `.cer` directly to the
   device using a trusted channel. Compare its SHA-256 fingerprint with
   the one on the PC before trusting it. Never click through a certificate
   warning. On a Windows client, run
   `Get-FileHash .\LinkedVault-Home.cer -Algorithm SHA256` in the folder
   containing the export. If it matches the fingerprint shown on the
   host, use **Current User → Trusted Root Certification Authorities**
   for that certificate. [Check the hash](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.utility/get-filehash)
   and [choose the certificate store](https://learn.microsoft.com/en-us/powershell/module/pki/import-certificate).
   On iPhone or iPad install the profile and follow
   [Apple’s certificate trust instructions](https://support.apple.com/en-us/102390).
   Only trust certificates from your own PC. Remove old profiles when
   replacing a certificate or retiring a device.
3. **Full library access** is checked for each new invitation. A trusted
   device can use every browser feature, including reading shared files,
   editing notes, collections and Home, and managing downloads with the
   PC’s saved accounts and disk space. Clear the box to limit access to
   newspapers and reading progress. The PC fixes this choice when you
   select **Pair device**. Open the HTTPS address on the other device.
   Choose **Scan QR code** to use its camera, or enter the eight-digit code.
   You can also open the invitation with the phone’s camera app. Neither
   method bypasses the certificate check.
   Keep both private. Either works once within five minutes. Five incorrect
   attempts, **Cancel pairing**, or **Stop sharing** invalidates both.
   If the host was minimized, bring it back to the foreground to refresh
   the invitation. A rejected code reduces the attempts shown on the host.
   A rejected browser origin leaves the attempt count unchanged. In that
   case, open the exact HTTPS address in a fresh browser tab and retry.
   Keep certificate checks enabled and never send anyone the code or QR.
4. Name the browser and choose whether to remember it. Pairing applies to
   that browser profile. Remembered access lasts up to 180 days. Uncheck
   the box for a session cookie valid for at most eight hours. For each
   additional browser, choose **Pair device** again on the host for a fresh
   invitation. Up to 32 active device grants can coexist. If a connection
   drops during pairing, check **Paired devices** before trying again.
5. Under **Paired devices** on the PC select a device to save permissions
   or revoke it, even while sharing is off. Existing devices keep their
   saved permissions. Older records with missing permissions keep those
   features disabled. Turn off progress for read-only newspaper access on
   a restricted device. A layout change affects all devices. Refresh Home
   to see changes.

**Stop sharing** keeps device grants for next time. Quitting stops both
listeners. Use a stable home address. Changing the address or renewing the
one-year certificate requires confirming a reset while stopped, replacing
the trusted certificate and pairing again. There is no automatic firewall
configuration, certificate installation, startup listener or Internet relay.

The scanner loads the local jsQR decoder only when needed, so a mobile
browser can scan without a built-in QR reader or a third-party service.
It processes the camera preview on the device and accepts only an exact
invitation for the current HTTPS origin. It never navigates to scanned URLs.
Leaving the page, switching tabs, cancelling, completing the scan or reaching
90 seconds releases the camera. Camera denial leaves manual entry available.

Select a shelf heading to show a grid of its current items. **All shelves**
returns to Home. Wide browser windows list Continue and Collections above
Newspapers in the sidebar. On phones the library opens the expanded Newspapers
grid when available. Swipe along the single row of tabs to find other shelves.
Swipe right on the grid or tap the menu icon to open the sidebar. Swipe left,
choose a shelf, or use Close to dismiss it. Both menus respect sharing and
shelf visibility. Home refreshes on focus when the reader and
dialogs are closed. The reader saves through the existing progress service.
The desktop owns server settings and the full clipping library.

Desktop and web share the shelf styles, typography and light and dark
color tokens. A desktop pointer can tilt the cover to preview the binding.
Touch users get a persistent preview button. Reduced motion disables the
tilt.

## Discover local files

In desktop Home choose **Library folders** (the folder icon or the entry
under **Add**), then **Add folder**. The native picker selects one local
directory. Adding it scans immediately. The defaults include subfolders,
require review, keep startup scans off and keep the folder desktop-only.
Change these independently under **Settings** for each folder. Use
**Scan now** after changing the contents or expanding the scope. A startup
scan runs once on first opening desktop Home in that session. There is no
continuous watcher. A scan reads the bytes of eligible files, so a large
video library can take time.

- **Review Inbox** lists newly discovered files in review-first mode. In
  auto-add mode, ambiguous names such as `001.pdf`, possible alternate
  versions and changed contents at a known path still require review.
  Use **Show in folder** to inspect the original in Explorer. **Ignore**
  removes the entry from view and **Ignored** lets you bring it back.
- **Files** shows one entry per accepted item. All accepted byte-identical
  copies across selected folders share an entry using SHA-256. A similar
  filename (including resolution suffixes) only suggests a match. **Keep
  separate** and **Link versions** decide whether those files share tags,
  collections and browser playback progress. Use **Copies** to choose a
  preferred file or unlink a version. After unlinking, shared labels and
  progress stay with the original item. Exact duplicates stay grouped.
- **Missing** preserves prior references when a scan can no longer see a
  path. Scan the destination to find a moved copy, then approve it if
  needed. Disabling subfolders immediately hides nested files. Removing a
  folder forgets its inventory and review decisions. Labels and playback
  positions stay keyed to the item. Scanning, ignoring, linking and
  removing folders never rename, edit, move or delete originals.

### Folder visibility

For browser access enable **Show this folder on the web** on the PC.
This applies to future accepted additions too. **This PC** also requires
the folder switch. For paired devices enable **Browse files in shared
folders** separately. **Search downloaded text** adds document text and
image previews. Media playback and progress each require their existing
grants. Only the desktop can select paths,
review unapproved items or change these settings.

Browser Home shows **Shared files** when accepted files are available.
The catalog picks an available shared copy before exposing its name,
even if a private copy is preferred on desktop. GET `/api/library/files`
lists the permitted items and GET `/api/library/files/{id}` returns a
document's extracted text or a bounded image preview. The existing media
routes handle audio and video. These routes use catalog identifiers.
Filesystem paths, copy locations and pending decisions stay on the PC.
Original folder access grants no access to the provider management APIs.

### PDF and ebook reader

Open an accepted book from Home, search or a collection. For older items,
choose **Library folders → Files → Read** on desktop or **Shared files**
in a browser. **Show in folder** remains available in the desktop file list.
For paired browsers, enable both **Browse files in shared folders** and
**Read shared PDFs and ebooks**. The second grant allows downloading
complete files.
The search grant still allows extracted PDF text previews separately.
Revocation stops new requests. It cannot retract bytes already delivered.

Use the arrows or enter a page or section number. Zoom changes PDF scale
or ebook type size. The bookmark button toggles a mark at the current
place. The list button opens bookmarks, the furthest place and ebook
contents. Without the progress grant a browser can read offline but cannot
save progress or bookmarks. Desktop continues to read the original files.
For a phone or tablet, see [offline reading](#reading-offline).

Desktop uses `open_library_book` and `book_places`. Web uses GET
`/api/library/books/{id}` and GET or PUT on its `/places` subroute.
The host resolves the available copy under the existing folder policy
and verifies the file digest before serving bytes. There are no new
path parameters. The existing SQLite writer stores one bounded settings
value per logical item at `library.book.{id}`. Older builds ignore it.
The position stores a one-based page or spine section, a zero-based
block and a fractional offset. Up to 512 bookmarks per book are shared
independently of resume. Opening alone does not move resume. Reopening
fetches the latest saved place. A stale write preserves the server's
place and offers a choice on the device that tried to save. The furthest
place is retained. Manually linked versions should have matching pagination.

PDF.js renders one page at a time in the app with a selectable text
layer. EPUB uses fflate in a worker and reads the package spine.
The MOBI parser supplies text sections for MOBI and AZW3. The reader
reflows text and displays supported local EPUB raster images. It discards
publisher styling, embedded scripts, links and remote resources. Complex
layouts and some legacy encodings may lose detail. Encrypted books are
unsupported. PDFs are limited to 128 MiB, ebooks to 64 MiB. EPUB archives
allow up to 8,192 entries, 16 MiB each and 192 MiB expanded in total.
Parsers are packaged locally with no external viewer or server runtime.

### Highlights, notes and book clips

Select text and choose **Highlight** or **Clip text**. Use **Notes and clips**
in the bottom toolbar to add a note at the current position, return to a
passage, edit its note and labels, or remove it. On PDFs and visible ebook
illustrations, **Clip area** opens the newspaper crop handles. On scanned
pages, use **Page text** for passages or **Clip area** for the image.
Saved area clips are compressed JPEG previews, up to 1,200 pixels on the
long edge. They do not change the original book.

For paired devices, turn on **Read and edit book highlights, notes and
clips** after enabling shared files and books.
The collection browsing and management grants control viewing and changing
labels. With both enabled, a comma-separated list can assign an annotation
to a collection or create a new one. The annotation has its own tags,
independent of the book's tags. Open it in **Collections** to return to
the book. Unavailable books retain their annotations in SQLite until the
source is reconnected. Only annotations on visible books appear in the catalog.

Remembered browsers cache the list alongside the book. Offline changes use
the newspaper draft pattern. Before sending, a draft can be edited locally.
After sending, its revision is fixed so the same change can safely retry.
If the PC has a newer edit, review the pending change in **Notes and clips**
and keep the PC version or save the local edit as a separate copy. Reopen a
book to pick up changes made elsewhere. Sync before removing device access
or clearing site data.

Desktop uses `book_annotations`. Browsers use GET and PUT on
`/api/library/books/{id}/annotations`. The existing SQLite writer saves
a versioned settings record per annotation and its shared file labels
atomically. A deleted record retains a null marker to prevent a replayed
creation from restoring it. The per-book bounds are 1,024 active records
and 8 MiB of annotation data. No schema change is required. Older builds
ignore these records. Text anchors use a verified quote and character offset
within a page or section. If a linked version differs, the quote remains in
the list and the reader skips highlighting mismatched text.

### Recognize text in a scan

Open a library PDF and choose **Page text** in the bottom toolbar, or
choose **Text** in a newspaper. Select English, Traditional Chinese or
Simplified Chinese, then **Scan page**. The language initially follows
the source (English for PDFs, Traditional Chinese for newspapers). Use
**Find on this page** and Enter or Shift+Enter to move between matches.
Select words to **Highlight** or **Clip text** and add a note, tags or
collections. The selection and highlights live in the text view. Use
the original for layout, illustrations or to check a quote. Columns,
small print, mixed languages and vertical text can confuse recognition.

When allowed to save, **Scan all pages** processes one page at a time.
It skips unavailable pages, existing scans and PDF pages with at least
40 characters after trimming each text run. **Scan page**
also works on an individual mixed page. **Rescan page** replaces the
shared text on success. A blank result keeps the existing text. **Stop
scan** leaves already committed pages searchable. Rerun the full scan
to continue. There is no background indexing job. A Home search result
marked **OCR** opens the matching page with the matching term selected.

Desktop and the local browser have full access. A paired browser needs
access to the newspaper or shared book, plus **Search downloaded text**
to read saved scans. **Save and replace recognized page text for library
search** allows updates. **Read and edit newspaper text highlights, notes
and clips** governs newspaper text annotations separately from image
clipping. PDF marks use the existing book
annotation grant. The usual collection grants apply to tags and collections.

The reader runs Tesseract.js on the reading device. The offline shell
tries to cache the worker, WebAssembly runtime and three language packs
(about 9.4 MB in total). Missing language files do not block offline reading
or search. Reconnect to the PC if a scan needs a missing file. Search
never starts the scanner. No outside OCR service is involved. The browser
sends recognized plain text to the PC on an authorized save. Remembered
browsers can keep viewed scans with cached books or editions, subject to
space and the access grant. Offline or read-only browser scans are for
the current view. Scan the page again with save access to include it in
library search. Turning a text page updates the normal reading place.
Scanning other pages does not advance it. Authorized offline annotations
follow the existing draft and conflict rules. Their quoted text survives
a different rescan.

Desktop IPC `library_ocr` and the same-origin POST `/api/library/ocr`
use the same Rust checks and writer. Schema v18 adds `library_ocr`, one
plain-text row per recognized PDF digest and page or newspaper page ID.
Each row holds up to 96 KiB of UTF-8 text. Newspaper media versions and
the preferred PDF digest must match the current catalog. Source files
are untouched. The database and its backups can contain private text.
To roll back, quit LinkedVault, preserve the current database and restore
the pre-upgrade backup with the older app. The backup predates subsequent
notes, progress and scans.

### Scan limits and persistence

The scanner supports the document types listed under search (except raw
`.bin`), common audio and video files, JPEG, PNG, WebP, EPUB, MOBI and
AZW3. Browser playback depends
on codec support. Image previews are capped at 12 MiB. The scanner skips
empty files, unsupported types, hidden or system entries, links and
junctions, known provider files and folders with `manifest.json`. It
rejects overlapping sources and application data roots. Select a smaller
folder when a scan would exceed 50,000 directory entries. The inventory
does not merge provider download records.

Schema v17 adds `library_folders` and `library_files` and extends the
`library_labels` media constraint in a transaction. Disk reads, hashing
and classification run outside the SQLite writer. The existing writer
publishes the changed rows and scan summary together. On an unchanged
rescan only the folder summary is updated. To roll back, quit LinkedVault,
preserve the newer database and restore the automatic pre-upgrade backup
with the previous binary. That backup predates newer metadata and review
decisions. The source folders need no rollback.

## Search downloaded text

On Home, typing filters recent items immediately. Press Enter or choose
**Search all downloads** to search beyond the shelves. For example, try
`typography "letter spacing"`. All words must occur within the same source
or its item title. Quotes keep a phrase together. Matching ignores case,
normalizes Unicode compatibility forms and folds whitespace. Punctuation
is literal. Use up to 12 terms and 160 characters. Collections keeps its
own filter.

### Search this device

A remembered HTTPS browser with text search enabled can press Enter or
choose **Search this device** when the PC is unreachable. The search reads
the browser's saved copies. It covers selectable PDF text, EPUB, MOBI and
AZW3 sections, newspaper page numbers and section names, existing page
transcriptions, permitted notes and labels, bookmarks and clipping drafts.
Unsent edits replace the old text and pending deletions stay hidden. A
browser without the text grant can still filter saved titles.

Results link to the page, passage, saved annotation or draft. A preview
keeps the previous reading place until you navigate. Search does not run
OCR. For scans, use **Page text** to recognize pages locally when needed.
The device can search only the page text it has saved for that edition or
PDF version. Video transcripts and attachments that only exist on the PC
require a connection to it.

The browser checks the current IndexedDB pairing, reuses the reader's
decoders one file at a time and returns up to 48 excerpts per batch. It
keeps no extra index or query history. Opening another result set cancels
the previous scan. Reconnecting never submits the query to the PC. To
search a large collection, allow time to read the files again.

Use a normal browser profile if copies need to survive a browser restart.
If IndexedDB explicitly rejects a Blob write, the reader retries the
aborted save with the same bytes and media type. The whole edition or book
must still fit the device limit and pass its access checks. This fallback
cannot restore a browser's cleared site data or a missing app cache.

### Search on the PC

On paired devices, **Search all titles** covers the device's allowed
media. Collection and tag names require **Browse shared collections**.
On the desktop, grant **Search downloaded text** separately to let a device
read excerpts from those media. This can reveal private notes if **See
clipping titles** is also enabled. Repeated queries can reveal more than
one excerpt, so only allow trusted devices. Search grants no playback,
progress, file downloads or management rights. Devices without text
access can search titles. Desktop and **This PC** have full local search.

Results show one excerpt per matching source. Select a page, video or
lesson to open it where supported. Desktop Coursera opens the course
folder. A transcript or attachment may have no playable video.

- Newspapers include edition names, dates, page numbers and section
  names. Recognized newspaper and library PDF pages also return OCR hits.
  Clipping notes remain searchable when their image goes missing.
- YouTube uses the published manifest, including transcript-only videos.
  Normalized transcripts take precedence over the corresponding VTT.
- LinkedIn Learning uses lesson titles and completed, tracked text files.
  Coursera uses its numbered module and lesson directories. Supported text
  includes UTF-8 plain text, Markdown, CSV, TSV, SRT, VTT, visible HTML,
  PDF text layers, Word document bodies, slides and Excel shared strings.
  Untracked extracted folders, encrypted documents, image-only documents,
  audio and video bytes are outside this search.

The desktop command `search_library` and authenticated same-origin POST
`/api/library/search` use the same read-only Rust service. Only a query
and optional numeric offset and skip are accepted. Requests carry no paths.
Search reads the current catalog, saved page text and verified provider
files on demand. It creates no separate search index or query history,
runs off the UI thread and keeps full durability. The tradeoff is another
scan on each submission. Two scans can run concurrently. A response returns
up to 48 hits or pauses between items after three seconds. The UI follows
continuations until a page fills. A large single course may take longer.
Refresh to restart if downloads or labels changed during a search.

Course documents are limited to 32 MiB input, 16 MiB text and 2 MiB per
HTML or Office XML part. PDF extraction is best effort, with decompression
limits and a 1,000-page cap. The existing ZIP reader processes selected XML
parts in memory. The already-transitive `dom_query` reads markup without
running scripts. `lopdf` adds Rust PDF parsing and its dependencies with
default features disabled. No native viewer, external process or download
service is required. Unsupported documents and unreadable portions can be
absent from results.

For reading and searching saved PDFs in a browser, PDF.js starts its
packaged module worker on demand. The build serves the installed worker
unchanged. The loading check verifies its bytes separately and keeps the
500 kB limit for application JavaScript.

## Notebook

Choose **Notebook** on Home or in the browser sidebar. Filter by saved
type, then search the list by title, words, quoted phrases, tags,
collection names or time. **Notes** also includes comments on highlights,
clips and bookmarks. Choose **Open source** to revisit a passage or page.
Edit reading notes and labels in the reader. Desktop **Open clip** opens
the saved newspaper crop. A browser can follow its source only when that
edition is available to it. The saved image stays on the PC.

While disconnected, Notebook lists saved reading material and local
drafts. **Waiting to sync** and **Review needed** use the reader's existing
queue. Removing a local copy removes it from offline results. Hidden or
missing originals can also disappear from the connected list. Filtering
does not delete saved annotations or change any source file.

In landscape on a phone, the browser player shows the current title beside
the video. Playlist previews use frames from visible videos. On devices with
media note access, typing below the video automatically saves to Notebook
after a short pause. Edits keep the time of the first keystroke. Select **New
note** to start another entry. Clearing the field keeps previously saved notes
in Notebook. At the end of a video,
a two-second warning appears over the player before the next playlist item
starts. Choose **Cancel autoplay** to stay on the current item.

**Bookmark this time** pauses the current video or lesson. Add optional
text and choose **Save bookmark**. Open a timestamp from Notebook to
preview it paused. Starting playback enables normal progress tracking.
Use the pencil to edit or remove a timestamp and its note. YouTube and
LinkedIn Learning use their desktop players. Desktop timestamp links for
Coursera and shared local video open the existing **This PC** browser
player with an opaque bookmark ID in the session fragment. The browser
removes that fragment on load. Media bookmarks require access to the PC.

Notebook uses the original permissions for each type of content and for
labels. Page and paragraph bookmarks require progress access. On paired
devices, **Read saved newspaper clipping notes in Notebook** also requires
clipping titles. **Read and edit timestamp bookmarks and their notes for
playable media** requires playback and access to the corresponding shelf
or shared file. A text search grant can still reveal clipping excerpts.

The desktop command `library_notebook` and authenticated GET and PUT
`/api/library/notebook` use the same Rust service. The list joins existing
saves in one SQLite read snapshot, excluding image bytes. Only manual
timestamps create new settings rows, one per source, track and millisecond
under `library.moment.*`. The writer checks the previous note before
applying an edit and accepts an identical retry. A stale edit fails
without overwriting the current note. No schema migration is required.
Older versions ignore these rows.

## Collections and tags

Choose **Collections** on Home, or **Open collections** if the shelf is
hidden. The shelf still previews recent clippings. Use **New collection**
to create a folder inside the selected collection, or change its parent.
Choose a collection in the sidebar or use the path selector on a phone.
Parents include items from all their descendants. Each item appears once.

From **All items**, choose the tag icon next to a newspaper edition, clipping,
YouTube download, LinkedIn Learning course or Coursera course. You can also
choose **Organize** from a Home preview. Enter comma-separated tags and
check multiple collections. Search titles or tags within the current view,
or filter by an exact tag. Assignments follow the provider and its library
item ID. A multi-video download or course is organized as a unit.

Use **Add rule** to combine up to 12 conditions with **Match all** or
**Match any**. Test for media type, an exact tag, part of a title, a saved
resume point, or an addition in the past 1–3,650 days. For example, combine
**Newspaper**, **Has tag** set to *Print* and **Added in last (days)** set
to *7*. Explicit assignments also appear in smart collections. Clippings
and devices without progress access never match a progress condition.
Use the pencil to change rules, rename, move or remove a collection.
Removal clears those assignments and moves children to the top level.
Original folders, files, tags, progress and clipping notes stay intact.

On a paired browser enable **Browse shared collections, rules and tags**
for read access. Collection names and rules are shared metadata. Each
device sees only items and item tags allowed by its media permissions.
Grant **Manage shared collections and tags for everyone** separately to
let a trusted device edit the shared tree, including renaming or removing
collections across the library, and organize its visible items. Creating
a clipping can also add names. Reading note excerpts requires the clipping and
downloaded text permissions described above.

Organization requires a connection. Opening or refreshing Collections
and returning focus reload the catalog. Concurrent edits to the same
definition or assignment are checked against the previous value. Refresh
before retrying a conflict. Smart results are computed on read.

Schema v16 adds `library_collections` and `library_labels`. It imports
existing collection names and reuses v15 clipping labels in place. Names
are unique across the tree (SQLite NOCASE) so offline drafts can continue
to use a name. A draft sent after a rename can recreate the old name.
Use names up to 64 characters without commas. To roll back, close the app,
preserve newer assets separately and restore the pre-upgrade database backup
with the previous binary. Later organizational changes will be lost.

## Moving between newspaper pages

On a multipage edition, hold and slide along the translucent left rail to
preview a printed page number such as A03. Releasing jumps to that page.
Cancelling leaves your place unchanged. With the rail focused, use the arrow
keys, Home or End. The bottom-center page picker lets you select a page or
step forward and back.

## Clipping an article

Open a newspaper, tap **Crop** at the bottom right or press **C**, then drag
across one page. The rail hides during selection. Tap **Cancel** or press
Escape to return to reading. On paired devices, first grant **Read
newspapers** and **Create newspaper clippings with notes and labels**.
The separate title-view permission does not grant creation or access to
note bodies.

Drag the corners to refine the selection. Arrow keys move a focused handle
by one source pixel, or ten with Shift. The magnifier uses the page already
on screen. The PC checks the selection against the original source and
requires at least 32 by 32 source pixels.

Use **Notes & tags** to add a Markdown note and comma-separated tags and
collections, then **Done**. Each field accepts up to 16 names of up to 64
characters. A clipping can be in multiple named collections. On desktop,
filter **Clippings** by tag or collection and open a clipping to see its
assignments and edit the note. The gallery filter matches direct assignments.

- **Save clipping** on a remembered browser stores the selection and
  annotations locally before sending. It automatically retries network
  interruptions while the library is open or when reopened. **Keep draft**
  stores a private draft until you choose **Send to PC**.
- **Offline editions** shows drafts, pending submissions and errors.
  Unsent drafts can be edited. After submission the request stays fixed
  so a lost reply can be retried with the same operation ID. Discarding
  a local draft cannot undo a save already accepted by the PC.
- Drafts contain page IDs, media version, normalized coordinates and
  annotations. They survive edition eviction. Previewing the region
  requires the same cached page version. A changed or missing source
  requires review. Reopen the current edition and redraw if necessary.
  Browser cleanup, pairing expiry or revocation can clear unsent drafts.
  No full clipping image or local path is sent by the browser.

POST `/api/library/editions/{job}/clippings` accepts up to 128 KiB of
same-origin JSON. The host checks the grant, edition and page ownership,
then uses the desktop crop service, staging recovery and single writer.
The reply confirms a save without exposing the clipping. The note, search
entry and assignments share the registration savepoint.

Schema v15 adds `newspaper_clipping_labels` with one row per assignment
and cascading deletion. Existing clippings have no labels until assigned.
Before rollback, close LinkedVault and restore the pre-upgrade SQLite
backup using the older binary. Preserve newer snapshots and notes separately.

## Reading offline

On a personal phone or tablet, pair over trusted HTTPS and leave **Remember
this browser** checked. Open a complete newspaper. Tap the bookmark icon
for **Reading places** and wait for **Available offline** before leaving
the network. The browser saves all pages automatically. Opening the same
HTTPS address offline shows saved newspapers and books. Session-only pairings
and the temporary PC browser link stay online-only.

- Open a PDF, EPUB, MOBI or AZW3 book in a shared folder while connected.
  The browser saves the whole file when it opens successfully. Check
  **Reading places** for **Available offline** and **Pin offline**. Book
  access works independently of newspaper access. The original files
  and their folder structure stay unchanged.
- **Offline library** on Home lists all copies, including older issues.
  Browsers without book access call this **Offline editions**.
  The defaults are seven days from last opening and 1,024 MB per browser.
  Change either limit here. Expired copies go first, then the least recently
  opened copies. Pins protect against both. If pins leave too little space,
  increase the limit or unpin an issue. Removing a copy leaves the PC files
  and pending reading changes alone.
- Click the bookmark icon in the newspaper toolbar to save the current page.
  Each issue has one bookmark. Click the icon on another page to move it,
  or click the checked icon to remove it. Use **Reading places** to jump to
  the bookmark or the furthest page. Use a clipping to keep a selected area
  and notes. Both appear in **Notebook**. Preview leaves progress unchanged.
  Continue uses your last stop, even when you went back to an earlier page.
  Keep the tab open or reopen the library to sync when the PC is reachable.
  Reopen the edition on another device to pick up your new position.
  If the PC rejects a queued update, the browser checks the current page list
  and retries once without unavailable pages. A skipped bookmark leaves the
  PC bookmark intact. The browser warns when changes were skipped and keeps
  the original update queued until the PC confirms the retry.
- When both devices moved, Continue keeps the PC position. Open the edition
  and choose **Resume from [device]** or **Keep PC position**. The choice
  clears the offer on the server. Either way, pages read, furthest progress
  and the bookmark sync independently.
- For books, **Waiting to sync** means the browser has changes for the PC.
  Leave the library open or reopen it when connected. If both devices
  moved, open the book and choose **Resume from offline device** or
  **Keep saved place**. The server retains the newer PC position until
  you accept the offline stop. Bookmark additions and removals merge
  independently. A later deliberate edit to the same mark takes effect
  when it reaches the PC.

The service worker caches the application shell. IndexedDB holds page
images, book files, manifests and pending changes for the remembered pairing. The
browser can evict site data, including pins and unsynced changes. A lost
offline device cannot receive revocation until it reconnects. Use a
protected browser profile and clear site data before transferring a device.
Changing the PC address creates a different browser origin. Sync first.

Book bytes and metadata use the same IndexedDB transaction, expiry checks,
pin controls and storage budget as newspaper editions. On reconnect the
browser checks folder visibility and device grants before syncing. A book
update carries the baseline revision, final stop, furthest place and
bookmark changes. An acknowledgement only clears its own event. SQLite
keeps the latest 16 retry IDs and one conflict offer in the existing book
setting. No database migration is needed. Older versions ignore these
fields and may drop them on a subsequent save. Sync before downgrading.

GET and PUT `/editions/{job}/sync` require both newspaper and progress
permissions. A grouped writer operation compares the last confirmed page
and server timestamp, merges coverage and stores a bookmark, one pending
offer and recent retry IDs in an edition-specific setting. The existing
progress tables and desktop save command remain compatible. No schema
upgrade is required.

## Playback and progress

In **Paired devices**, select **Browse courses** or **Browse YouTube videos**
and **Play videos in allowed shelves**. Enable **Sync reading and playback
progress** for resume. The PC's local browser
session has full library and download access. Keep its launch link private.

- Select a video or course in Home, Continue or search. The player opens
  paused on the saved lesson. Choose Play or select another track. Preview
  and merely opening the player leave progress unchanged. The player saves
  after playback starts, periodically, on pause, on moving to another lesson,
  on hiding the tab and before returning to Home. Leave via **Back to library**
  to wait for confirmation. Closing the browser abruptly can lose the last
  few seconds. Reopen the item on the second device to read the new position.
- YouTube and LinkedIn Learning use the same records as the desktop players.
  YouTube offers downloaded captions when available. Coursera previously
  had only a folder action, which the desktop retains. The web player
  remembers the last Coursera lesson and time per completed download in
  `library.coursera.<id>` in the existing settings table. No migration is needed.
- Coursera discovery includes MP4s under the downloader's exact
  `class/NN_module/NN_lesson/` layout, with a 10,000-entry inspection limit.
  Other files placed there with that extension can also appear. Keep unrelated
  files outside those lesson folders. Moving or renaming a lesson changes its ID.
  The browser must support the original codec. There is no transcoding.
- For video and course playback the latest accepted save wins. There is no offline queue, conflict resolution
  or live handoff while two players are already open.

## Downloads from a browser

**Add and manage downloads across all providers** is an independent grant.
It exposes queue titles and actions for all four providers even when some
Home shelves are hidden. Grant it only to trusted devices. It allows use
of the PC's saved accounts and disk space. Only the desktop configures them.

- On a paired device, choose **Send to PC** on Home. Paste one HTTPS link to
  a YouTube video, LinkedIn Learning course, Coursera course or dated World
  Journal issue, then select **Download on PC**. The PC queues and saves
  the download. **Add a newspaper** also accepts a catalog edition and date.
  On the PC’s local browser use **Quick Add** and **Queue download**.
  Set the download folder on the desktop first. Newspapers reuse the last
  batch's destination and image settings. YouTube requests video only.
  Use desktop for playlists,
  transcript options, paths, advanced filters, scheduling and forced redownloads.
- **Downloads** shows up to 200 jobs with active work first. Select a supported
  action to pause, resume, continue, retry or cancel. Check the scope before
  confirming cancellation. For a newspaper this cancels the whole batch.
  YouTube cancellation may remove partial data. Live Coursera work can be
  cancelled, with pause available while queued. YouTube retry is limited
  to a single video-only run. Historical file deletion and resets stay on desktop.
- The host reads workflow runs and newspaper jobs. It rechecks the current
  job, state, revision and available commands before dispatch to existing
  provider and workflow operations. It never accepts a browser-supplied
  output path, credentials, executable, arbitrary fetch URL or SQL.
  If the connection drops, refresh the queue before resubmitting.

## What Home reads and writes

- `app/library.rs` reads a single SQLite snapshot. It limits the result before
  sending it to the UI. Typing filters that result. Existing provider screens
  still provide full histories. Collections and submitted searches use the
  full catalog. Collections renders 40 items at a time. Folder discovery
  adds up to 12 accepted items to the Home projection.
- Opening a newspaper uses the existing reader. The full-page cover is decoded
  on demand with the thumbnail worker limit. Viewing a cover writes neither
  progress nor cache metadata.
- Newspapers appear first by default. Home groups editions by the latest three
  available publication dates, skipping gaps. NEW marks the newest group.
  The snapshot includes complete days alongside the usual twelve editions
  and older Continue picks. Opening the shelf shows the full snapshot.
- Newspaper captions put the downloaded Chinese title first, with smaller
  English text to its right. Both saved names are searchable. Older offline
  copies can display a matching standard edition name. Special issues keep
  their own titles when available.
- Customize home saves the ordered visible sections (`library.home.sections`)
  and newspaper view (`library.home.newspaperDays`, 1–3 days or 0 for a compact
  row) together in the existing settings table. Both are shared. Older clients
  that send only sections preserve the day count. Collapsing a day is temporary.
  Viewport, theme and sidebar state stay local. No migration is needed.
- Removing a newspaper stages its directory beside the original while the
  database commits. A commit error restores the original. Cleanup happens
  off the writer. If interrupted, inspect any `.linkedvault-removing-*`
  directory before deleting it. History deletion can still remove progress.

## Browser integration

The **This PC** action in `app/library_web.rs` binds to an OS-assigned IPv4
loopback port. It serves the packaged frontend through Tauri's asset
resolver. In development, build the frontend first. The listener is off at
startup. Each start generates a fresh session secret. The browser removes
the bootstrap fragment, retains the secret in tab session storage for reload
and sends it in the Authorization header. Keep the launch link private.
Stopping access prevents further requests. Pages already displayed and
writes already accepted by the database writer can survive disconnection.

The browser uses same-origin requests under `/api/library`. The
library routes include GET `/home`, POST `/search`, PUT `/sections`, GET and PUT `/collections` and `/notebook`,
GET `/editions/{id}/cover`,
GET `/editions/{id}/pages`, GET `/editions/{id}/pages/{pageId}?v={version}`
and PUT `/editions/{id}/progress`. The host validates Host, Origin for writes,
session authorization, edition visibility, page ownership and media version.
It only returns reader fields from the native manifest. Request bodies are
limited to 4 KiB except for collection, notebook, annotation, page text,
book place, edition sync and clipping requests, which
accept up to 128 KiB. Edition sync accepts up to 1,024 visited pages.
Page images are limited to 32 MiB. Home and reading progress share
the existing writer and schema. The host directly uses already locked
Hyper HTTP/1, hyper-util, http-body-util and getrandom for bounded HTTP
handling and session generation.

The optional Windows listener uses the selected private IP on TCP
43621 and checks the peer subnet. The desktop can temporarily enable an
isolated HTTP responder on this socket. It accepts a direct, credential-free
GET of `/` for the exact host and port and returns only the public setup
attachment. It never dispatches to the library router. Stopping the download,
starting pairing, stopping sharing or reaching the five-minute deadline
closes this path. It is disabled at every launch.

The library uses TLS 1.3. Only frontend assets
and POST `/api/library/pair` are public over HTTPS. Pairing requires
a same-origin JSON request with a one-time secret. The QR uses a URL fragment
which is immediately removed. Same-origin writes explicitly use the
host root as the referrer to avoid inheriting an opaque Origin from the
page's no-referrer policy. The server still rejects missing, null or
foreign origins with 403 before checking an invitation. A mismatched
invitation returns 422 while attempts remain and 410 once it is unusable.
Subsequent requests use a Secure, HttpOnly,
SameSite=Strict host cookie. Cookies are scoped by host, so use a trusted
PC and avoid untrusted HTTPS services on the same address. The Rust host
checks expiry and grants for every API request, including page images.
Revoking access cannot retract data already received or cancel accepted writes.

Windows DPAPI protects `library-network.dpapi` beside the database. It holds
the server key, certificates, grants and token digests. Changes use atomic
replacement before publication. The CA signing key is discarded after issuing
one IP-specific server certificate. Only the public CA can be exported.
Deleting the profile while stopped loses all device grants and server identity.
Device management, paths and credentials are desktop-only.

GET and PUT `/play/{provider}/{encodedItem}` load a playlist and update
progress. GET `/stream/{provider}/{encodedItem}/{track}` uses the existing
range reader with a 2 MiB response limit for media. Native CORS and cache
headers are removed. HTTPS checks grants on every request. Local HTML media
elements cannot set the session header, so the PC browser uses a per-resource
HMAC ticket bound to the current session. Treat these URLs as private until
Stop access. This uses the existing locked ring dependency directly. GET and
POST `/downloads` return the queue and accept narrowly typed commands.

`if-addrs` provides interface addresses and masks unavailable from Rust std.
`rcgen` issues the certificate locally and `qrcode` renders SVG without an
image codec or a remote generator. The server reuses the existing Rustls
stack through `tokio-rustls`, ring, `time` for certificate validity and
`subtle` for secret comparisons. No additional native TLS runtime is needed.

## Verification

For folder discovery run `npm run verify:persistence`, the Rust
`app::library::discovery` tests and the browser checks below. Verify that
identical copies group, different bytes require review for similar names,
a private preferred copy is filtered out before web selection, changed
contents require review and the originals survive removal. The HTTPS
fixture exercises file grants, revocation, preview and range requests.
The desktop Home verification opens a generated MOBI through mocked IPC.
It saves and removes a highlight, checks the note and verifies the text
anchor after resizing. The HTTPS fixture also creates PDF area clips,
highlights and EPUB passages offline, edits a note concurrently and checks
both versions plus tag filtering and collection navigation after reconnect.
The paired browser fixture opens generated PDF and EPUB files on two
devices and checks page rendering, script isolation, reading order,
paragraph restoration, conflicting updates and bookmark creation and removal.
The same fixture goes offline, reloads both books, edits bookmarks and
reconnects after a competing PC save. It drops a successful reply to
verify that replay preserves both devices' changes.

The desktop fixture recognizes Chinese newspaper text using both language
packs and exercises cancellation. The HTTPS test generates a raster PDF,
a mixed PDF and a newspaper page in temporary storage. It checks page
search, marks, permissions, offline recognition, reconnect and the absence
of requests to outside origins while scanning. The persistence gate
verifies the v17 backup and v18 migration.

Run `npm run build` and `npm run verify:library-home`. The latter uses Chrome
by default and accepts `PLAYWRIGHT_CHANNEL` and `LIBRARY_SCREENSHOTS`.
It exercises the compiled UI with synthetic HTTP and Tauri responses,
including search at 320, 768 and 1440 pixels. The Rust tests under
`app::library::search` and `library_search` check files, phrases, pagination
and alternate captions. The paired host checks search grants and removal
of a downloaded document. With the browser smoke flags, a page hit must
open the correct page even when a different page is saved for resume.
The notebook checks cover narrow, tablet and desktop layouts, cached
bookmarks, offline edits, clipping drafts, labels, restricted access,
timestamp edits and previewing without changing Continue. A disconnected
phrase search must reach its passage, including across paragraphs, without
calling PC search or OCR. The paired fixture tests a missing language pack,
an IndexedDB Blob rejection, 52 ordered page hits across batches and
reconnecting without submitting an offline query.
The `app::library_web` Rust regression starts a temporary host with a disposable
database and real images. It verifies unauthorized and cross-edition requests,
layout validation, progress readback and shutdown. To exercise the compiled
frontend in Chrome against that host, run these commands from the repository
root in PowerShell after `npm run build`.

```powershell
$env:LINKVAULT_BROWSER_SMOKE = '1'
$env:LINKVAULT_PAIRING_SMOKE = '1'
try { npm run cargo:test -- --locked --lib app::library_web -- --test-threads=1 }
finally { Remove-Item Env:LINKVAULT_BROWSER_SMOKE, Env:LINKVAULT_PAIRING_SMOKE }
```

The Windows HTTPS test binds only to loopback. Its client verifies the test
CA, checks failed attempts and expiry, isolates two grants and reloads the
protected profile after revocation. Chrome accepts only the disposable key
for this test. The pairing smoke test also disconnects a browser, reopens
a cached issue, saves a bookmark and exercises a two-device conflict.
It checks touch selection, magnification, keyboard adjustment and an
offline clipping draft edited across reloads. It drops the first save
confirmation and verifies that the browser retries the identical request.
It also sends a course link to the host and exercises queue controls.
Set `LIBRARY_QR_CHECK` to a local jsQR browser bundle to also
decode the generated SVG. Optionally set `LIBRARY_TEST_CLIP` to an absolute
path to a disposable browser-compatible 45-second MP4 longer than 2 MiB.
That enables seeking and resume checks with two separately paired browsers,
save failure recovery and cross-device collection edits. With the same clip,
run `node scripts/verify-library-video.mjs` from `apps/desktop` after a build
to check landscape layout, note capture, and playlist transitions against
a test playlist. No production listener
or trust store is changed and the test scheduler has no active supervisor.

The Rust tests for `app::library`, newspaper progress, thumbnails and removal
use isolated databases. The queue and clipping library browser tests also
visit Home with pending work.
