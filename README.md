<p align="center">
  <a href="https://lumenjs.org"><img src="docs/sun.svg" width="84" alt=""></a>
</p>
<h1 align="center">Lumen</h1>
<p align="center">A JavaScript engine and runtime written from scratch in Rust.</p>
<p align="center">
  <a href="https://lumenjs.org/docs">Documentation</a> ·
  <a href="https://lucid-softworks.github.io/lumen/">Playground</a> ·
  <a href="examples">Examples</a> ·
  <a href="https://github.com/lucid-softworks/lumen/releases">Releases</a>
</p>

Run JavaScript from the command line, serve HTTP requests, or embed the engine in a Rust application. Lumen supports ES modules and CommonJS, with a native JIT on ARM64 and x86-64.

Use trusted scripts when [embedding JavaScript in Rust](docs/development.md#embedding-javascript-in-rust).
The runtime builder's Node module allowlist controls module resolution; it does not sandbox scripts or disable host globals.
If your application must execute untrusted scripts, enforce isolation outside Lumen in a separate least-privileged process.

## Install

On macOS or Linux, install the nightly runtime with one command.

```sh
curl -fsSL https://lumenjs.org/install.sh | bash
```

Open a new terminal and run `lumen` for an interactive shell.

On Windows x64, [download the standalone engine](https://github.com/lucid-softworks/lumen/releases/download/nightly/lumen-x86_64-pc-windows-msvc.exe). It runs JavaScript files without runtime APIs such as `Lumen.serve`.

## Manage npm and JSR packages

Run these commands in your project directory. Lumen can create `package.json`
on the first add. Lumen reads and updates existing pnpm, Bun and npm lockfiles.
It creates `lumen.lock` only when none of those files exists.

```sh
lumen add is-odd
lumen add jsr:@std/assert
lumen add -D @types/is-odd
lumen install
lumen install --frozen-lockfile --offline
lumen remove is-odd @types/is-odd
```

Lumen hard-links content-addressed files into shared dependency trees.
Projects with identical resolutions can reuse a tree through symlinks. See the [package manager guide](docs/package-manager.md)
for store configuration and current limitations.

## Bundle an application

```sh
lumen build ./a.ts ./b.jsx -o app.js
lumen app.js
lumen compile ./cli.ts
./cli --help
```

`build` writes one JavaScript file and runs the entries in order when you launch it.
Omit `-o` to print the bundle. Experimental `compile` is shorthand for
`build --compile --native`. It uses Rust and Cargo to link an executable.
Use `build --compile` for the default embedded image. See the
[bundling guide](docs/development.md#application-bundles) for target options and limitations.

## Start a server

Save this as `server.mjs`.

```js
Lumen.serve(() => new Response("Hello from Lumen!"), {
  hostname: "127.0.0.1",
  port: 3847,
});
```

```sh
lumen server.mjs
```

Open [localhost on port 3847](http://127.0.0.1:3847) to see the response.

## Contributing

**We only accept LLM-generated changes.** We do not accept human-written code, including tests. See the [contribution guide](CONTRIBUTING.md) for the required authorship declaration and PR checklist.

**We build Lumen from scratch.** From the parser and JIT to the runtime APIs, we implement features ourselves. We don’t accept PRs that add external dependencies. The PR check flags new packages in Cargo and npm manifests and lockfiles, including transitive dependencies.

See the [development guide](docs/development.md) for build instructions, engine internals, conformance tests and benchmarks.

[MIT license](LICENSE)
