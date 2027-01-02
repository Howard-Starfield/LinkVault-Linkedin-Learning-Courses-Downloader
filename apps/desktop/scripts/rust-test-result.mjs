// A terminated Windows test process can exit zero without finishing the suite.
export function verifyRustTestResult(output) {
  const started = /^running (\d+) tests?\r?$/m.exec(output);
  const summary = /^test result: ok\. (\d+) passed; 0 failed; (\d+) ignored; 0 measured; 0 filtered out;/m.exec(output);
  if (!started || !summary || Number(summary[1]) === 0 ||
      Number(started[1]) !== Number(summary[1]) + Number(summary[2])) {
    throw new Error("Rust library tests did not report a complete, passing run.");
  }
}
