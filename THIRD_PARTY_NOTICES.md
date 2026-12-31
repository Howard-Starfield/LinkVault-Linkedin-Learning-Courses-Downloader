# Third-Party Notices

LinkVault uses third-party dependencies governed by their respective licenses.

The native Coursera implementation was informed by the
[coursera-dl](https://github.com/coursera-dl/coursera-dl) project. That project
is licensed under the GNU Lesser General Public License, version 3 or later.
The applicable license text is preserved in `coursera-dl.LICENSE`.

Dependency-specific notices and source information are also available from the
committed npm and Cargo lockfiles.

## Local text recognition

The reader bundles [Tesseract.js](https://github.com/naptha/tesseract.js)
and [Tesseract.js Core](https://github.com/naptha/tesseract.js-core),
both 7.0.0. The worker includes the upstream third-party notices and
the Apache License, Version 2.0. The MIT-licensed
[`@tesseract.js-data` packages](https://github.com/naptha/tessdata)
for `eng`, `chi_tra` and `chi_sim` (1.0.0) supply the integerized
`4.0.0_best_int` models derived from
[Tesseract Best](https://github.com/tesseract-ocr/tessdata_best),
distributed under the Apache License, Version 2.0.

## Unicode normalization

The Newspaper Clippings search index uses `unicode-normalization` 0.1.25 from
[unicode-rs/unicode-normalization](https://github.com/unicode-rs/unicode-normalization).
It is distributed under the MIT License or the Apache License, Version 2.0, at
the user's option.

## Tiptap editor packages

The Newspaper Clippings editor adapter includes `@tiptap/core`,
`@tiptap/react`, `@tiptap/starter-kit`, `@tiptap/markdown`,
`@tiptap/suggestion`, and `@tiptap/extension-list`, each at version 3.31.4.
Their source is available from
[ueberdosis/tiptap](https://github.com/ueberdosis/tiptap). These packages are
licensed under the MIT License:

```text
MIT License

Copyright (c) 2025, Tiptap GmbH

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
