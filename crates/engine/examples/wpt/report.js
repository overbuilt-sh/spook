// Served as /resources/testharnessreport.js, which is there for browsers to
// fill in. Leaves one line for the harness and one for each test.
(() => {
  const clean = text => String(text ?? "").replace(/[\t\r\n]+/g, " ").slice(0, 300);
  // Whoever runs this keeps the time.
  setup({ explicit_timeout: true, output: false });
  add_completion_callback((tests, harness) => {
    const lines = [[harness.status, "", clean(harness.message)]];
    for (const test of tests) lines.push([test.status, clean(test.name), clean(test.message)]);
    Object.defineProperty(window, "__report", { value: lines.map(line => line.join("\t")).join("\n") });
  });
})();
