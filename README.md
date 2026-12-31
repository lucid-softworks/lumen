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
For untrusted scripts, use a separate least-privileged process. Rust embedders on Linux (x86-64 or ARM64), macOS and 64-bit Windows can try the [experimental sandbox worker](docs/sandbox.md).

## Install

Install the nightly runtime on Windows x64 from PowerShell or Command Prompt.

```powershell
powershell -NoProfile -c "irm https://lumenjs.org/install.ps1 | iex"
```

On an Apple Silicon Mac or Linux, run

```sh
curl -fsSL https://lumenjs.org/install.sh | bash
```

Both installers put `lumen` in `~/.lumen/bin` by default. Restart your terminal and run
`lumen --version` to check the install or `lumen` to start the interactive shell.
The Windows installer includes OpenSSL for HTTPS and other TLS features.

To install a specific version or roll back, choose a [release](https://github.com/lucid-softworks/lumen/releases)
with a runtime for your platform. Replace the example version below with that release.

```powershell
iex "& {$(irm https://lumenjs.org/install.ps1)} -Version 1.2.3"
```

```sh
curl -fsSL https://lumenjs.org/install.sh | LUMEN_RELEASE=v1.2.3 bash
```

Use `-Version nightly` or `LUMEN_RELEASE=nightly` to switch back. Older releases
without a Windows runtime ZIP can't be installed through PowerShell.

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

## Lint JavaScript and TypeScript

Run `lumen lint src` to check a project or `lumen lint --rules` to see the available checks.
The [experimental linter](docs/lint.md) reads `.oxlintrc.json` and runs configured JavaScript plugins inside Lumen.
Only enable plugins you trust. Use `lumen lint --no-config-lookup src` to skip project configuration.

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

> **Lumen has no official coin or token.** Lucid Softworks has not authorised anyone to launch one on the project’s behalf.

[MIT license](LICENSE)
