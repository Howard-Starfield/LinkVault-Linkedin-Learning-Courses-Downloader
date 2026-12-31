export function installClippingLibraryBrowserHarness() {
  const svg = (label) => `data:image/svg+xml,${encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="700"><rect width="100%" height="100%" fill="#ede6d2"/><path d="M20 70h1160M20 190h1160M20 310h1160M20 430h1160M20 550h1160M20 680h1160" stroke="#8b806b"/><text x="24" y="42" fill="#27231d" font-size="22">${label}</text></svg>`)}`;
  const details = Array.from({ length: 500 }, (_, index) => ({
    id: `00000000-0000-4000-8000-${String(index + 1).padStart(12, "0")}`,
    title: `Transit archive clipping ${index + 1}`,
    noteMarkdown: index === 0 ? "Initial note about community transit" : `Research note ${index + 1}`,
    editionCode: `E${String(index % 13).padStart(2, "0")}`,
    editionName: `World Journal Edition ${index % 13 + 1}`,
    publicationDate: `2026-07-${String(index % 28 + 1).padStart(2, "0")}`,
    pageNumber: `A${index % 40 + 1}`,
    imageUrl: svg(`Clipping ${index + 1}`),
    sourceAvailable: true,
    sourceJobId: `source-job-${index + 1}`,
    sourcePageId: `source-page-${index + 1}`,
    sourceMediaVersionSnapshot: 7,
    normalizedRect: { x: 0.2, y: 0.62, width: 0.35, height: 0.18 },
    assetState: "ready",
    assetErrorCode: null,
    storageStatus: "connected",
    assetWidth: 1200,
    assetHeight: 700,
    revision: 1,
    createdAt: 1000 + index,
    updatedAt: 2000 + index
  }));
  const summary = (detail) => ({
    id: detail.id,
    title: detail.title,
    noteExcerpt: detail.noteMarkdown.slice(0, 80),
    editionCode: detail.editionCode,
    editionName: detail.editionName,
    publicationDate: detail.publicationDate,
    pageNumber: detail.pageNumber,
    thumbnailReady: false,
    thumbnailUrl: null,
    thumbnailVersion: null,
    sourceAvailable: detail.sourceAvailable,
    assetState: detail.assetState,
    assetErrorCode: detail.assetErrorCode,
    assetVersion: 1,
    assetWidth: detail.assetWidth,
    assetHeight: detail.assetHeight,
    revision: detail.revision,
    createdAt: detail.createdAt,
    updatedAt: detail.updatedAt
  });
  window.__CLIPPING_LIBRARY_TEST__ = {
    details,
    pageCalls: [],
    detailCalls: [],
    thumbnailCalls: [],
    updateCalls: [],
    deleteCalls: [],
    recoveryCalls: [],
    progressCalls: [],
    checkpointCalls: [],
    checkpointFail: false,
    recoveryDrafts: new Map(),
    invalidRecoveryIds: new Set(),
    searchCalls: [],
    rootChecks: 0,
    conflictNext: false,
    failNext: false,
    updateDelayMs: 30
  };
  window.__NEWSPAPER_CLIPPINGS_API__ = {
    async getLibraryItem(jobId) {
      const detail = window.__CLIPPING_LIBRARY_TEST__.details.find((item) => item.sourceJobId === jobId);
      if (!detail) throw "NEWSPAPER_SOURCE_JOB_NOT_FOUND";
      return {
        jobId,
        editionCode: detail.editionCode,
        editionName: detail.editionName,
        publicationDate: detail.publicationDate,
        status: "completed",
        outputDir: "D:\\Newspapers\\edition",
        pageCount: 3,
        completedCount: 3,
        updatedAt: detail.updatedAt,
        thumbnailReady: false,
        readPageCount: 0
      };
    },
    async getReaderManifest(jobId) {
      const detail = window.__CLIPPING_LIBRARY_TEST__.details.find((item) => item.sourceJobId === jobId);
      if (!detail) throw "NEWSPAPER_SOURCE_JOB_NOT_FOUND";
      return [
        { id: `${detail.sourcePageId}-other-1`, jobId, canonicalIndex: 0, pageNumber: "A01", status: "completed", mediaUrl: svg("Other page 1"), mediaVersion: 7, pixelWidth: 1200, pixelHeight: 700 },
        { id: `${detail.sourcePageId}-other-2`, jobId, canonicalIndex: 1, pageNumber: "A02", status: "completed", mediaUrl: svg("Other page 2"), mediaVersion: 7, pixelWidth: 1200, pixelHeight: 700 },
        { id: detail.sourcePageId, jobId, canonicalIndex: 2, pageNumber: detail.pageNumber, status: "completed", mediaUrl: svg("Exact source page"), mediaVersion: 7, pixelWidth: 1200, pixelHeight: 700 }
      ];
    },
    async saveReadingProgress(jobId, pageId) {
      window.__CLIPPING_LIBRARY_TEST__.progressCalls.push({ jobId, pageId });
      return { jobId, lastPageId: pageId, lastPageIndex: 2, furthestPageIndex: 2, readPageCount: 1, updatedAt: Date.now() };
    },
    async checkpoint(request) {
      const test = window.__CLIPPING_LIBRARY_TEST__;
      test.checkpointCalls.push(structuredClone(request));
      if (test.checkpointFail) throw "CLIPPING_RECOVERY_FAILED";
      const existing = test.recoveryDrafts.get(request.clippingId);
      if (existing && existing.writerSessionId !== request.writerSessionId) throw "CLIPPING_RECOVERY_WRITER_CONFLICT";
      if (existing && existing.writerSequence > request.writerSequence) throw "CLIPPING_RECOVERY_STALE_SEQUENCE";
      test.recoveryDrafts.set(request.clippingId, { ...structuredClone(request), updatedAt: Date.now() });
      return {
        clippingId: request.clippingId,
        writerSessionId: request.writerSessionId,
        writerSequence: request.writerSequence
      };
    },
    async loadRecovery(clippingId) {
      const test = window.__CLIPPING_LIBRARY_TEST__;
      const detail = test.details.find((item) => item.id === clippingId);
      const draft = test.recoveryDrafts.get(clippingId);
      if (!draft) return { status: "none", canonicalRevision: detail.revision, identity: null, draft: null };
      if (test.invalidRecoveryIds.has(clippingId)) {
        return {
          status: "invalid",
          canonicalRevision: detail.revision,
          identity: { clippingId, writerSessionId: draft.writerSessionId, writerSequence: draft.writerSequence },
          draft: null
        };
      }
      return {
        status: draft.baseRevision === detail.revision ? "matching" : "canonical_changed",
        canonicalRevision: detail.revision,
        identity: {
          clippingId,
          writerSessionId: draft.writerSessionId,
          writerSequence: draft.writerSequence
        },
        draft: {
          baseRevision: draft.baseRevision,
          title: draft.title,
          markdown: draft.markdown,
          updatedAt: draft.updatedAt
        }
      };
    },
    async claimRecovery(request) {
      const test = window.__CLIPPING_LIBRARY_TEST__;
      const draft = test.recoveryDrafts.get(request.clippingId);
      if (!draft || draft.writerSessionId !== request.priorWriterSessionId || draft.writerSequence !== request.priorWriterSequence) {
        throw "CLIPPING_RECOVERY_WRITER_CONFLICT";
      }
      draft.writerSessionId = request.writerSessionId;
      draft.writerSequence = 1;
      return window.__NEWSPAPER_CLIPPINGS_API__.loadRecovery(request.clippingId);
    },
    async discardRecovery(identity) {
      const test = window.__CLIPPING_LIBRARY_TEST__;
      const draft = test.recoveryDrafts.get(identity.clippingId);
      if (!draft) return;
      if (draft.writerSessionId !== identity.writerSessionId) throw "CLIPPING_RECOVERY_WRITER_CONFLICT";
      if (draft.writerSequence !== identity.writerSequence) throw "CLIPPING_RECOVERY_STALE_SEQUENCE";
      test.recoveryDrafts.delete(identity.clippingId);
      test.invalidRecoveryIds.delete(identity.clippingId);
    },
    async getPage(request) {
      const test = window.__CLIPPING_LIBRARY_TEST__;
      test.pageCalls.push({ ...request, at: performance.now() });
      const selected = request.label;
      const matches = !selected ? test.details : test.details.filter(item =>
        selected.tag ? item.tags?.includes(selected.tag) : item.collections?.includes(selected.collection));
      return {
        labels: [
          ...Array.from(new Set(test.details.flatMap(item => item.collections ?? [])), collection => ({collection})),
          ...Array.from(new Set(test.details.flatMap(item => item.tags ?? [])), tag => ({tag}))
        ],
        items: matches.slice(request.offset, request.offset + request.limit).map(summary),
        total: matches.length,
        offset: request.offset,
        limit: request.limit
      };
    },
    async getDetail(id) {
      window.__CLIPPING_LIBRARY_TEST__.detailCalls.push(id);
      return structuredClone(window.__CLIPPING_LIBRARY_TEST__.details.find((item) => item.id === id));
    },
    async update(request) {
      const test = window.__CLIPPING_LIBRARY_TEST__;
      test.updateCalls.push(structuredClone(request));
      const detail = test.details.find((item) => item.id === request.clippingId);
      if (test.holdUpdate) {
        await new Promise(resolve => { test.releaseUpdate = resolve; });
        delete test.releaseUpdate;
      }
      await new Promise((resolve) => setTimeout(resolve, test.updateDelayMs));
      if (test.failNext) {
        test.failNext = false;
        throw "CLIPPING_DATABASE_WRITE_FAILED";
      }
      if (test.conflictNext) {
        test.conflictNext = false;
        detail.noteMarkdown = "Saved in another window";
        detail.revision += 1;
        throw "CLIPPING_REVISION_CONFLICT";
      }
      if (request.expectedRevision !== detail.revision) throw "CLIPPING_REVISION_CONFLICT";
      detail.title = request.title.trim();
      detail.noteMarkdown = request.noteMarkdown;
      detail.revision += 1;
      detail.updatedAt += 1;
      const draft = test.recoveryDrafts.get(request.clippingId);
      if (request.checkpoint && draft
        && draft.writerSessionId === request.checkpoint.writerSessionId
        && draft.writerSequence <= request.checkpoint.writerSequence) {
        test.recoveryDrafts.delete(request.clippingId);
      }
      return structuredClone(detail);
    },
    async delete(request) {
      const test = window.__CLIPPING_LIBRARY_TEST__;
      test.deleteCalls.push(structuredClone(request));
      const index = test.details.findIndex((item) => item.id === request.clippingId);
      if (index < 0) throw "CLIPPING_NOT_FOUND";
      if (test.details[index].revision !== request.expectedRevision) throw "CLIPPING_REVISION_CONFLICT";
      test.details.splice(index, 1);
      return { clippingId: request.clippingId, deleted: true };
    },
    async recoverAsset(clippingId) {
      const test = window.__CLIPPING_LIBRARY_TEST__;
      test.recoveryCalls.push(clippingId);
      const detail = test.details.find((item) => item.id === clippingId);
      if (!detail) throw "CLIPPING_NOT_FOUND";
      detail.assetState = "ready";
      detail.assetErrorCode = null;
      return structuredClone(detail);
    },
    async ensureThumbnail(id) {
      const test = window.__CLIPPING_LIBRARY_TEST__;
      test.thumbnailCalls.push(id);
      return { status: "generated", thumbnailUrl: svg("Thumbnail"), thumbnailVersion: "1-1", width: 1024, height: 597 };
    },
    async search(query, offset) {
      const test = window.__CLIPPING_LIBRARY_TEST__;
      const started = performance.now();
      const normalized = query.toLowerCase();
      let matches = test.details.filter((item) => `${item.title} ${item.noteMarkdown} ${item.editionName} ${item.editionCode} ${item.publicationDate} ${item.pageNumber}`.toLowerCase().includes(normalized));
      if (normalized === "transit") matches = test.details;
      test.searchCalls.push({ query, offset, elapsed: performance.now() - started });
      return {
        items: matches.slice(offset, offset + 50).map((detail) => ({
          clipping: summary(detail),
          matchedFields: detail.noteMarkdown.toLowerCase().includes(normalized) ? ["title", "note", "edition", "date", "page"] : ["title", "edition", "date", "page"],
          snippets: [{ field: "note", parts: [{ text: detail.noteMarkdown, highlighted: detail.noteMarkdown.toLowerCase().includes(normalized) }] }],
          possibleMatch: false
        })),
        total: matches.length,
        offset,
        limit: 50,
        noteSearchApplied: query.length >= 3,
        revision: 1
      };
    },
    async searchPossible(query) {
      const test = window.__CLIPPING_LIBRARY_TEST__;
      return {
        items: test.details.slice(475, 500).map((detail) => ({
          clipping: summary(detail), matchedFields: ["note"],
          snippets: [{ field: "note", parts: [{ text: `Possible ${query}`, highlighted: false }] }], possibleMatch: true
        })),
        limit: 25,
        revision: 1
      };
    },
    async listRoots() {
      return [{ rootId: "root-1", kind: "download_snapshot", displayPath: "D:\\Newspapers\\Newspaper snapshots", status: "offline", lastCheckedAt: null }];
    },
    async checkRoot(rootId) {
      window.__CLIPPING_LIBRARY_TEST__.rootChecks += 1;
      return { rootId, kind: "download_snapshot", displayPath: "D:\\Newspapers\\Newspaper snapshots", status: "connected", lastCheckedAt: 1 };
    },
    async reconnectRoot(rootId) {
      return { status: "connected", root: { rootId, kind: "download_snapshot", displayPath: "D:\\Newspapers\\Newspaper snapshots", status: "connected", lastCheckedAt: 1 } };
    },
    async openRoot() {}
  };
}
