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

## Install

On macOS or Linux, install the nightly runtime with one command.

```sh
curl -fsSL https://lumenjs.org/install.sh | bash
```

Open a new terminal and run `lumen` for an interactive shell.

On Windows x64, [download the standalone engine](https://github.com/lucid-softworks/lumen/releases/download/nightly/lumen-x86_64-pc-windows-msvc.exe). It runs JavaScript files without runtime APIs such as `Lumen.serve`.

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

## Packages, scripts and tools

The runtime CLI includes [Aube](https://github.com/aubepkg/aube). In a project with a `package.json`, try these commands.

```sh
lumen install           # install dependencies
lumen add -D vitest     # add a development dependency
lumen run build         # check dependencies and run the project's build script
lumen exec vitest run   # use the project's installed Vitest
lumen dlx cowsay hi     # use a local binary or fetch and run it temporarily
```

Use `lumen pm --help` for the full command list. [Package manager details](docs/development.md#package-manager) cover workspaces, Aube shortcuts and Node selection.

## Contributing

See the [development guide](docs/development.md) for build instructions, engine internals, conformance tests and benchmarks.

[MIT license](LICENSE)
