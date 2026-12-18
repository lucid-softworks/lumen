# Vite 8 React build

Run from the repository root with npm and a release build of Lumen.

```sh
npm ci --prefix examples/vite-react
target/release/lumen-cli examples/vite-react/build.cjs
```

Expect `Both React builds passed`. The CommonJS entry loads Vite's ES module
and builds a client-side React Hello World app twice through Rolldown.
Each build checks the HTML entry, greeting and a unique build ID in memory.
