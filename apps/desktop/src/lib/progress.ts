/**
 * Runs saves one after another so two quick saves (for example a pause and a
 * close) reach the writer in the order they were made.
 */
export function createSerialRunner() {
  let tail: Promise<unknown> = Promise.resolve();
  return {
    /** Resolves once every save queued so far has finished (successfully or not). */
    drain(): Promise<void> {
      return tail.then(() => undefined);
    },
    run<T>(task: () => Promise<T>): Promise<T> {
      const result = tail.then(task, task);
      tail = result.catch(() => undefined);
      return result;
    }
  };
}

export type SerialRunner = ReturnType<typeof createSerialRunner>;

/**
 * State shared by every video of one player session: the single save queue
 * (so a switch-away save and the close save are serialized together) and the
 * closing flag. After `beginClose`, navigation and ordinary saves must stop.
 */
export function createPlaybackSession(runner = createSerialRunner()) {
  let closing = false;
  return {
    runner,
    isClosing: () => closing,
    canNavigate: () => !closing,
    /** Returns false when a close is already under way. */
    beginClose(): boolean {
      if (closing) return false;
      closing = true;
      return true;
    }
  };
}

export type PlaybackSession = ReturnType<typeof createPlaybackSession>;
