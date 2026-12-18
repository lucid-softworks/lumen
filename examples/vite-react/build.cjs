// Run multiple builds in one process to exercise Rolldown's worker callbacks
// and catch accidental reuse of the previous bundle.
const load = require("node:module").createRequire(__filename);
const { build } = load("vite");

async function check() {
  for (const id of ["first-build", "second-build"]) {
    const { output } = await build({
      root: __dirname,
      configFile: false,
      logLevel: "silent",
      define: { __BUILD_ID__: JSON.stringify(id) },
      build: { write: false },
    });
    const html = output.find((file) => file.fileName === "index.html");
    const entry = output.find((file) => file.type === "chunk" && file.isEntry);
    if (!entry || !html?.source.includes("/" + entry.fileName) ||
        !entry.code.includes("Hello World!") || !entry.code.includes(id)) {
      throw new Error("Invalid React bundle for " + id);
    }
  }
  console.log("Both React builds passed");
}

check().catch((error) => {
  console.error(error);
  process.exit(1);
});
