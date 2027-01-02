# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.1](https://github.com/lucid-softworks/lumen/compare/v0.3.0...v0.3.1) - 2027-01-02

### Fixed

- *(intl)* use ordinary spaces in date parts like Node.js 26 ([#1748](https://github.com/lucid-softworks/lumen/pull/1748))
- *(engine)* use the Windows time zone for local dates and Intl ([#1702](https://github.com/lucid-softworks/lumen/pull/1702))
- *(fs)* report what a recursive mkdir created ([#1719](https://github.com/lucid-softworks/lumen/pull/1719))
- *(fs)* create and delete links to directories on Windows ([#1721](https://github.com/lucid-softworks/lumen/pull/1721))
- *(fs)* preserve non-UTF-8 path output bytes ([#1759](https://github.com/lucid-softworks/lumen/pull/1759))
- *(assert)* match Node.js compareSmallSets for loose Set deepEqual ([#1758](https://github.com/lucid-softworks/lumen/pull/1758))
- *(url)* hide backing fields and preserve readable inspection ([#1757](https://github.com/lucid-softworks/lumen/pull/1757))
- *(fs)* validate truncate lengths before changing file contents ([#1756](https://github.com/lucid-softworks/lumen/pull/1756))
- *(fs)* match the Node 26 Dirent property layout ([#1754](https://github.com/lucid-softworks/lumen/pull/1754))
- *(assert)* compare Set items and Map keys loosely in deepEqual ([#1745](https://github.com/lucid-softworks/lumen/pull/1745))
- *(util)* label proxies in inspect like Node.js 26 ([#1747](https://github.com/lucid-softworks/lumen/pull/1747))
- *(buffer)* follow the Node.js 26 changes in decoding and search ([#1746](https://github.com/lucid-softworks/lumen/pull/1746))
- *(fs)* return paths in the encoding asked for ([#1728](https://github.com/lucid-softworks/lumen/pull/1728))
- *(assert)* reject arguments that make throws pass unchecked ([#1708](https://github.com/lucid-softworks/lumen/pull/1708))
- *(path)* keep reserved device names in win32 paths ([#1706](https://github.com/lucid-softworks/lumen/pull/1706))
- *(buffer)* validate the arguments of Buffer.concat ([#1705](https://github.com/lucid-softworks/lumen/pull/1705))
- *(querystring)* read property values before encoding keys ([#1712](https://github.com/lucid-softworks/lumen/pull/1712))
- *(util)* validate the parseArgs config ([#1707](https://github.com/lucid-softworks/lumen/pull/1707))
- *(stream)* run an idle Writable hook before write returns ([#1701](https://github.com/lucid-softworks/lumen/pull/1701))
- *(process)* report the Node.js 26 version ([#1749](https://github.com/lucid-softworks/lumen/pull/1749))

### Performance

- *(lumen)* skip prototype walks for proven sparse array misses ([#1731](https://github.com/lucid-softworks/lumen/pull/1731))
- *(lumen)* keep nearby out-of-order integer keys in the dense index ([#1730](https://github.com/lucid-softworks/lumen/pull/1730))
- *(lumen)* build Sets directly from dense arrays with intrinsic iteration ([#1715](https://github.com/lucid-softworks/lumen/pull/1715))

### Testing

- use Node.js 26 as the reference version ([#1733](https://github.com/lucid-softworks/lumen/pull/1733))

## [0.3.0](https://github.com/lucid-softworks/lumen/compare/v0.2.1...v0.3.0) - 2027-01-01

### Fixed

- *(lumen)* construct typed arrays from large dense numeric arrays ([#1697](https://github.com/lucid-softworks/lumen/pull/1697))
- *(lumen)* build the engine for WebAssembly again ([#1688](https://github.com/lucid-softworks/lumen/pull/1688))
- *(interpreter)* run a returned call before closing the for-of iterator ([#1694](https://github.com/lucid-softworks/lumen/pull/1694))
- *(intl)* preserve opposite signs in number range identity ([#1674](https://github.com/lucid-softworks/lumen/pull/1674))
- *(intl)* share number range affixes the way ICU does ([#1666](https://github.com/lucid-softworks/lumen/pull/1666))
- *(process)* report memory and CPU use on Windows ([#1689](https://github.com/lucid-softworks/lumen/pull/1689))
- *(process)* ignore the case of environment names on Windows ([#1686](https://github.com/lucid-softworks/lumen/pull/1686))
- *(os)* report the real system information on Windows ([#1685](https://github.com/lucid-softworks/lumen/pull/1685))
- *(node)* support MessagePort listener objects ([#1667](https://github.com/lucid-softworks/lumen/pull/1667))
- *(util)* use the host's system error numbers ([#1687](https://github.com/lucid-softworks/lumen/pull/1687))
- *(node)* prevent MessagePort replay across listener phases ([#1693](https://github.com/lucid-softworks/lumen/pull/1693))
- *(runtime)* separate package export URL suffixes from file paths ([#1681](https://github.com/lucid-softworks/lumen/pull/1681))

### Maintenance

- clear Rust warnings on ARM64 and x86-64 ([#1680](https://github.com/lucid-softworks/lumen/pull/1680))

### Performance

- *(lumen)* compile private class members ([#1698](https://github.com/lucid-softworks/lumen/pull/1698))
- *(bytecode)* run yield* on the bytecode VM ([#1695](https://github.com/lucid-softworks/lumen/pull/1695))
- *(lumen)* round short toFixed results with exact integer arithmetic ([#1683](https://github.com/lucid-softworks/lumen/pull/1683))
- *(lumen)* defer object creation for pure numeric array maps ([#1679](https://github.com/lucid-softworks/lumen/pull/1679))

## [0.2.1](https://github.com/lucid-softworks/lumen/compare/v0.2.0...v0.2.1) - 2027-01-01

### Fixed

- *(intl)* pick unit plurals from the displayed magnitude ([#1014](https://github.com/lucid-softworks/lumen/pull/1014))
- *(intl)* preserve number range signs and infinite endpoints ([#1662](https://github.com/lucid-softworks/lumen/pull/1662))
- *(node)* support one-shot MessagePort listeners ([#1566](https://github.com/lucid-softworks/lumen/pull/1566))
- *(stream)* add legacy Stream.prototype.pipe ([#1634](https://github.com/lucid-softworks/lumen/pull/1634))
- *(url)* resolve relative sources in url.resolve ([#1645](https://github.com/lucid-softworks/lumen/pull/1645))
- *(node)* match ArrayBuffer bounds and ASCII transcoding in Buffer ([#1540](https://github.com/lucid-softworks/lumen/pull/1540))
- *(runtime)* follow ordered ESM package export arrays ([#1599](https://github.com/lucid-softworks/lumen/pull/1599))
- *(web)* preserve externrefs across WebAssembly table operations and calls ([#1677](https://github.com/lucid-softworks/lumen/pull/1677))

### Performance

- *(jit)* scalar-replace private array copies across numeric reductions ([#1668](https://github.com/lucid-softworks/lumen/pull/1668))
- *(jit)* batch numeric array mutations in counted loops ([#1670](https://github.com/lucid-softworks/lumen/pull/1670))
- *(lumen)* accelerate dense numeric array searches in builtins and loops ([#1671](https://github.com/lucid-softworks/lumen/pull/1671))
- *(bytecode)* fold strided sparse array writes and nullish sums ([#1669](https://github.com/lucid-softworks/lumen/pull/1669))

## [0.2.0](https://github.com/lucid-softworks/lumen/compare/v0.1.26...v0.2.0) - 2026-12-31

### Added

- *(fs)* run Node promise and callback filesystem I/O on Rust workers ([#1654](https://github.com/lucid-softworks/lumen/pull/1654))

### Fixed

- *(node)* report promise hook errors before execution resumes ([#1555](https://github.com/lucid-softworks/lumen/pull/1555))
- *(util)* show the properties and cause of errors in inspect ([#1649](https://github.com/lucid-softworks/lumen/pull/1649))
- *(events)* report the value of an unhandled error event ([#1647](https://github.com/lucid-softworks/lumen/pull/1647))
- *(node)* write whole characters in Buffer.write and check its arguments ([#1646](https://github.com/lucid-softworks/lumen/pull/1646))
- *(web)* add legacy codes and cause to DOMException ([#1648](https://github.com/lucid-softworks/lumen/pull/1648))
- *(runtime)* reject exhausted ESM export conditions ([#1641](https://github.com/lucid-softworks/lumen/pull/1641))
- *(web)* preserve ports on whitespace and encode URL query and fragment delimiters ([#1539](https://github.com/lucid-softworks/lumen/pull/1539))

### Performance

- *(web)* move structuredClone graph traversal and copying to Rust ([#1658](https://github.com/lucid-softworks/lumen/pull/1658))
- *(typescript)* share native type erasure across runtime and bundler ([#1655](https://github.com/lucid-softworks/lumen/pull/1655))
- *(web)* move Base64 and TextEncoder.encodeInto to Rust ([#1652](https://github.com/lucid-softworks/lumen/pull/1652))
- *(runtime)* share intrinsic prototype maps across realm snapshots ([#1643](https://github.com/lucid-softworks/lumen/pull/1643))
- *(buffer)* move codecs, search, comparison and validation to native operations ([#1656](https://github.com/lucid-softworks/lumen/pull/1656))

## [0.1.26](https://github.com/lucid-softworks/lumen/compare/v0.1.25...v0.1.26) - 2026-12-31

### Added

- *(embed)* reuse prepared classic scripts across fresh realms ([#1631](https://github.com/lucid-softworks/lumen/pull/1631))

### Fixed

- *(lexer)* treat slash after keyword property name as division ([#1625](https://github.com/lucid-softworks/lumen/pull/1625))
- *(runtime)* respect null targets in ESM subpath exports ([#1624](https://github.com/lucid-softworks/lumen/pull/1624))
- *(intl)* use plural units for nonzero compact and scientific scales ([#1319](https://github.com/lucid-softworks/lumen/pull/1319))
- *(runtime)* share SharedArrayBuffer storage across worker messages ([#1577](https://github.com/lucid-softworks/lumen/pull/1577))
- *(date)* parse local times after month/day/year dates ([#1619](https://github.com/lucid-softworks/lumen/pull/1619))
- *(engine)* expose live fn.arguments across compiled bytecode and JIT frames ([#1532](https://github.com/lucid-softworks/lumen/pull/1532))
- *(node)* resolve CommonJS parent directory requests relative to the caller ([#1587](https://github.com/lucid-softworks/lumen/pull/1587))
- *(node)* resolve CommonJS dot requests from the calling directory ([#1586](https://github.com/lucid-softworks/lumen/pull/1586))
- *(node)* forward inherited fork stdout after decoding IPC frames ([#1612](https://github.com/lucid-softworks/lumen/pull/1612))
- *(runtime)* run standard stream write callbacks on the next tick ([#1610](https://github.com/lucid-softworks/lumen/pull/1610))
- *(node)* honor explicit module.exports in synchronous ESM loads ([#1601](https://github.com/lucid-softworks/lumen/pull/1601))
- *(node)* transfer MessagePorts over worker channels ([#1571](https://github.com/lucid-softworks/lumen/pull/1571))
- *(util)* validate styleText streams like Node ([#1632](https://github.com/lucid-softworks/lumen/pull/1632))
- *(node)* expose MessagePort listener aliases ([#1573](https://github.com/lucid-softworks/lumen/pull/1573))
- *(node)* respect stream color support in util.styleText ([#1591](https://github.com/lucid-softworks/lumen/pull/1591))
- *(node)* allow events.once to resolve without removeListener ([#1579](https://github.com/lucid-softworks/lumen/pull/1579))
- *(node)* support buffered synchronous gzip chunks for npm tar writers ([#1615](https://github.com/lucid-softworks/lumen/pull/1615))
- *(node)* alias EventEmitter.off to removeListener ([#1616](https://github.com/lucid-softworks/lumen/pull/1616))
- *(node)* add ServerResponse assignSocket and detachSocket ([#1407](https://github.com/lucid-softworks/lumen/pull/1407))
- *(runtime)* isolate MessagePort delivery from mocked timers ([#1583](https://github.com/lucid-softworks/lumen/pull/1583))
- *(buffer)* match Node argument checks, ranges and transcoding ([#1368](https://github.com/lucid-softworks/lumen/pull/1368))
- *(runtime)* resolve nested ESM package export conditions ([#1589](https://github.com/lucid-softworks/lumen/pull/1589))
- *(web)* abort served Request signals when the client disconnects ([#1234](https://github.com/lucid-softworks/lumen/pull/1234))
- *(runtime)* resolve absolute imports without a referrer ([#1574](https://github.com/lucid-softworks/lumen/pull/1574))
- *(web)* keep MessagePort internals out of JSON ([#1565](https://github.com/lucid-softworks/lumen/pull/1565))
- *(runtime)* expose the Node process string tag for worker detection ([#1595](https://github.com/lucid-softworks/lumen/pull/1595))
- *(runtime)* prefer package main over the bundler module field ([#1593](https://github.com/lucid-softworks/lumen/pull/1593))
- *(runtime)* skip effectful CommonJS accessors in named export discovery ([#1582](https://github.com/lucid-softworks/lumen/pull/1582))
- *(web)* consume atomic operands during Wasm label scanning ([#1637](https://github.com/lucid-softworks/lumen/pull/1637))

### Performance

- *(embed)* cache named property reads on host handles ([#1640](https://github.com/lucid-softworks/lumen/pull/1640))
- *(lumen)* specialize x64 typed-array loops and reuse verified bytecode ([#1638](https://github.com/lucid-softworks/lumen/pull/1638))
- *(web)* support mutable Headers and captured counters in Fetch plans ([#1628](https://github.com/lucid-softworks/lumen/pull/1628))
- *(web)* reuse HTTP connections and lower eligible Fetch handlers on Linux ([#1627](https://github.com/lucid-softworks/lumen/pull/1627))
- *(jit)* inline ASCII string indexing, substring and Math.max on x64 ([#1228](https://github.com/lucid-softworks/lumen/pull/1228))
- *(lexer)* separate keyword and punctuation tracking from token emission ([#1622](https://github.com/lucid-softworks/lumen/pull/1622))
- *(json)* avoid format! for unicode escapes in write_json_quote ([#1606](https://github.com/lucid-softworks/lumen/pull/1606))
- *(globals)* replace per-unit format! in escape() ([#1605](https://github.com/lucid-softworks/lumen/pull/1605))
- *(uri)* replace per-byte format! in encodeURI and encodeURIComponent ([#1604](https://github.com/lucid-softworks/lumen/pull/1604))
- *(typedarray)* avoid per-byte format! in toHex, Vec<char> in fromHex, and pre-size toBase64 ([#1603](https://github.com/lucid-softworks/lumen/pull/1603))
- *(engine)* avoid temporary DataView byte allocations ([#1602](https://github.com/lucid-softworks/lumen/pull/1602))
- *(date)* parse fixed-width UTC timestamps directly ([#1558](https://github.com/lucid-softworks/lumen/pull/1558))
- *(bytecode)* add unboxed integer self_rec fast path ([#1552](https://github.com/lucid-softworks/lumen/pull/1552))

### Testing

- *(engine)* exercise recursive activation arguments across tiers ([#1521](https://github.com/lucid-softworks/lumen/pull/1521))
- *(cli)* check hook registration changes across promise reactions and await ([#1528](https://github.com/lucid-softworks/lumen/pull/1528))
- *(node)* cover Buffer JSON copy semantics and invalid inputs ([#1572](https://github.com/lucid-softworks/lumen/pull/1572))
- *(node)* cover ServerResponse rejected chunks and status recovery ([#1545](https://github.com/lucid-softworks/lumen/pull/1545))

## [0.1.25](https://github.com/lucid-softworks/lumen/compare/v0.1.24...v0.1.25) - 2026-12-29

### Added

- *(sandbox)* isolate JavaScript workers on Linux, macOS and Windows ([#1556](https://github.com/lucid-softworks/lumen/pull/1556))
- *(embed)* expose owned and borrowed Uint8Array helpers ([#1548](https://github.com/lucid-softworks/lumen/pull/1548))

### Changed

- *(url)* replace the native URL parser with lucid-url ([#1537](https://github.com/lucid-softworks/lumen/pull/1537))

### Fixed

- *(jit)* validate live code and metadata on activation call-IC retry ([#1546](https://github.com/lucid-softworks/lumen/pull/1546))
- *(stream)* cancel unfinished writable work on destroy ([#1554](https://github.com/lucid-softworks/lumen/pull/1554))
- *(node)* align http write() and end() chunk, falsy and destroyed handling with Node ([#1544](https://github.com/lucid-softworks/lumen/pull/1544))
- *(web)* grow WebAssembly tables and preserve externref values ([#1560](https://github.com/lucid-softworks/lumen/pull/1560))

### Performance

- *(interp)* compile eligible top-level loops in run_script and run_list_at ([#1551](https://github.com/lucid-softworks/lumen/pull/1551))
- *(json)* pre-size JSON.stringify output buffer for objects and arrays ([#1550](https://github.com/lucid-softworks/lumen/pull/1550))
- *(promise)* skip default constructor lookups in Promise.resolve and await ([#1549](https://github.com/lucid-softworks/lumen/pull/1549))

## [0.1.24](https://github.com/lucid-softworks/lumen/compare/v0.1.23...v0.1.24) - 2026-12-29

### Fixed

- *(node)* convert and validate HTTP header values once across setHeader and appendHeader ([#1524](https://github.com/lucid-softworks/lumen/pull/1524))
- *(node)* reject header writes after HTTP headers are sent ([#1427](https://github.com/lucid-softworks/lumen/pull/1427))
- *(node)* allow repl.REPLServer and https.Server to be called without new ([#1520](https://github.com/lucid-softworks/lumen/pull/1520))
- *(node)* preserve interleaved HTTP raw headers ([#1533](https://github.com/lucid-softworks/lumen/pull/1533))
- *(http2)* send the full uncorked response batch before resetting ([#1523](https://github.com/lucid-softworks/lumen/pull/1523))
- *(node)* initialize REPLServer on legacy subclass instances ([#1518](https://github.com/lucid-softworks/lumen/pull/1518))
- *(http2)* report write after end before checking the chunk ([#1517](https://github.com/lucid-softworks/lumen/pull/1517))
- *(web)* retry disconnect probes after a client drains the initial prefix ([#1519](https://github.com/lucid-softworks/lumen/pull/1519))

### Performance

- *(runtime)* reduce cold start for CLI scripts and embedded runtimes ([#1542](https://github.com/lucid-softworks/lumen/pull/1542))
- *(strings)* stop collecting split results at the requested limit ([#1530](https://github.com/lucid-softworks/lumen/pull/1530))
- *(regexp)* collect numbered capture spans for replacement callbacks ([#1529](https://github.com/lucid-softworks/lumen/pull/1529))
- *(json)* copy ASCII spans between quotes and backslashes ([#1527](https://github.com/lucid-softworks/lumen/pull/1527))
- *(engine)* parse short decimal strings without a float parser ([#1526](https://github.com/lucid-softworks/lumen/pull/1526))
- *(date)* format ISO timestamps in one fixed-width buffer ([#1525](https://github.com/lucid-softworks/lumen/pull/1525))
- *(engine)* validate packed slice elements while copying ([#1246](https://github.com/lucid-softworks/lumen/pull/1246))
- *(collections)* reuse the hash entry when evicting cache keys ([#1245](https://github.com/lucid-softworks/lumen/pull/1245))
- *(node)* check plain cookie headers for escapes once ([#1242](https://github.com/lucid-softworks/lumen/pull/1242))
- *(node)* reuse encoded single-write HTTP response buffers ([#1241](https://github.com/lucid-softworks/lumen/pull/1241))

## [0.1.23](https://github.com/lucid-softworks/lumen/compare/v0.1.22...v0.1.23) - 2026-12-29

### Fixed

- *(util)* show the value of boxed primitives in inspect ([#1509](https://github.com/lucid-softworks/lumen/pull/1509))
- *(web)* normalize URL Web IDL scalar strings ([#1445](https://github.com/lucid-softworks/lumen/pull/1445))
- *(node)* validate Writable chunks before queue admission ([#1513](https://github.com/lucid-softworks/lumen/pull/1513))
- *(node)* preserve ClientRequest connection destination ([#1512](https://github.com/lucid-softworks/lumen/pull/1512))
- *(url)* normalize href in url.parse ([#1510](https://github.com/lucid-softworks/lumen/pull/1510))
- *(node)* send HTTP statuses from 600 to 999 to the client ([#1508](https://github.com/lucid-softworks/lumen/pull/1508))
- *(node)* stop HTTP/2 responses after stream destruction ([#1494](https://github.com/lucid-softworks/lumen/pull/1494))
- *(http2)* drop connection header in Http2ServerResponse ([#1500](https://github.com/lucid-softworks/lumen/pull/1500))

## [0.1.22](https://github.com/lucid-softworks/lumen/compare/v0.1.21...v0.1.22) - 2026-12-28

### Fixed

- *(engine)* parse legacy month/day/year dates at midnight ([#1502](https://github.com/lucid-softworks/lumen/pull/1502))
- *(engine)* preserve valid surrogate pairs in String.prototype.toWellFormed ([#1491](https://github.com/lucid-softworks/lumen/pull/1491))
- *(node)* validate HTTP/2 response status before sending headers ([#1498](https://github.com/lucid-softworks/lumen/pull/1498))
- *(node)* reject null HTTP/2 compatibility response chunks ([#1493](https://github.com/lucid-softworks/lumen/pull/1493))
- *(node)* add Http2ServerResponse appendHeader and case-insensitive writeHead ([#1489](https://github.com/lucid-softworks/lumen/pull/1489))
- *(node)* reject null HTTP/2 response header values ([#1490](https://github.com/lucid-softworks/lumen/pull/1490))
- *(node)* keep direct writeHead fields out of the header cache ([#1437](https://github.com/lucid-softworks/lumen/pull/1437))
- *(web)* preserve Unicode scalar values in WebSocket frames ([#1495](https://github.com/lucid-softworks/lumen/pull/1495))
- *(web)* decode valid URLSearchParams escapes alongside malformed input ([#1492](https://github.com/lucid-softworks/lumen/pull/1492))

## [0.1.21](https://github.com/lucid-softworks/lumen/compare/v0.1.20...v0.1.21) - 2026-12-28

### Fixed

- *(engine)* give sloppy functions own arguments and caller ([#1235](https://github.com/lucid-softworks/lumen/pull/1235))
- *(node)* support callable hash, hmac, stats and secure context constructors ([#1438](https://github.com/lucid-softworks/lumen/pull/1438))
- *(node)* add Writable end-state properties and write-after-end error code ([#1432](https://github.com/lucid-softworks/lumen/pull/1432))
- *(node)* allow tls, fs, dgram, tty, child_process, readline and zlib constructors to be called without new ([#1426](https://github.com/lucid-softworks/lumen/pull/1426))
- *(node)* add ServerResponse informational and trailer methods ([#1421](https://github.com/lucid-softworks/lumen/pull/1421))
- *(web)* preserve served requests on client half-close ([#1360](https://github.com/lucid-softworks/lumen/pull/1360))
- *(fetch)* convert redirect status before URL parsing ([#1387](https://github.com/lucid-softworks/lumen/pull/1387))

### Performance

- *(engine)* trace retired realm anchors without rescanning the heap ([#1478](https://github.com/lucid-softworks/lumen/pull/1478))
- *(engine)* borrow string keys and accelerate ordinary Reflect.get reads ([#1477](https://github.com/lucid-softworks/lumen/pull/1477))
- *(engine)* speed up controlled loops, accessors and object updates ([#1472](https://github.com/lucid-softworks/lumen/pull/1472))
- *(engine)* move typed array bytes in place for copyWithin ([#1381](https://github.com/lucid-softworks/lumen/pull/1381))
- *(web)* inline single-byte WebAssembly immediates ([#1443](https://github.com/lucid-softworks/lumen/pull/1443))

## [0.1.20](https://github.com/lucid-softworks/lumen/compare/v0.1.19...v0.1.20) - 2026-12-28

### Added

- *(embed)* support HTMLDDA semantics for host callables ([#1383](https://github.com/lucid-softworks/lumen/pull/1383))
- *(web)* add Response.redirect ([#1377](https://github.com/lucid-softworks/lumen/pull/1377))
- *(web)* add TextEncoder.encodeInto ([#1376](https://github.com/lucid-softworks/lumen/pull/1376))

### Fixed

- *(engine)* keep built-in state in internal slots ([#1366](https://github.com/lucid-softworks/lumen/pull/1366))
- *(iterator)* keep the state of built-in iterators out of their properties ([#1336](https://github.com/lucid-softworks/lumen/pull/1336))
- *(http)* preserve header spelling in raw headers and server replies ([#1355](https://github.com/lucid-softworks/lumen/pull/1355))
- *(node)* keep response header order instead of sorting by name ([#1346](https://github.com/lucid-softworks/lumen/pull/1346))
- *(os)* support primitive conversion of scalar getters ([#1430](https://github.com/lucid-softworks/lumen/pull/1430))
- *(timers)* reject invalid promise timer options before scheduling ([#1429](https://github.com/lucid-softworks/lumen/pull/1429))
- *(timers)* preserve the abort reason as the cause of AbortError ([#1428](https://github.com/lucid-softworks/lumen/pull/1428))
- *(diagnostics_channel)* preserve results when tracing has no subscribers ([#1423](https://github.com/lucid-softworks/lumen/pull/1423))
- *(diagnostics_channel)* validate channel names and subscription callbacks ([#1418](https://github.com/lucid-softworks/lumen/pull/1418))
- *(trace_events)* distinguish empty categories from invalid tracing options ([#1417](https://github.com/lucid-softworks/lumen/pull/1417))
- *(diagnostics_channel)* resolve traceCallback positions from the end ([#1416](https://github.com/lucid-softworks/lumen/pull/1416))
- *(os)* validate PID bounds and report non-integer priorities as range errors ([#1415](https://github.com/lucid-softworks/lumen/pull/1415))
- *(url)* normalize legacy URL strings before formatting ([#1353](https://github.com/lucid-softworks/lumen/pull/1353))
- *(diagnostics_channel)* publish inside bound stores before running the callback ([#1414](https://github.com/lucid-softworks/lumen/pull/1414))
- *(trace_events)* keep shared categories enabled until the last owner disables ([#1413](https://github.com/lucid-softworks/lumen/pull/1413))
- *(assert)* validate match inputs without coercing non-strings ([#1412](https://github.com/lucid-softworks/lumen/pull/1412))
- *(node)* compare RegExp lastIndex and enumerable properties on dates and regexps ([#1411](https://github.com/lucid-softworks/lumen/pull/1411))
- *(util)* reject invalid callbacks before calling the original function ([#1410](https://github.com/lucid-softworks/lumen/pull/1410))
- *(path)* validate basename arguments and strip whole-path suffixes ([#1409](https://github.com/lucid-softworks/lumen/pull/1409))
- *(querystring)* stringify array values by index ([#1408](https://github.com/lucid-softworks/lumen/pull/1408))
- *(events)* make EventEmitter.prototype methods enumerable ([#1403](https://github.com/lucid-softworks/lumen/pull/1403))
- *(node)* decode Writable strings before queuing writes ([#1402](https://github.com/lucid-softworks/lumen/pull/1402))
- *(crypto)* validate the arguments of the random functions ([#1401](https://github.com/lucid-softworks/lumen/pull/1401))
- *(crypto)* reject Hash and Hmac updates after digest ([#1400](https://github.com/lucid-softworks/lumen/pull/1400))
- *(node)* validate the StringDecoder encoding and pass strings through ([#1399](https://github.com/lucid-softworks/lumen/pull/1399))
- *(node)* allow stream, http and net constructors to be called without new ([#1395](https://github.com/lucid-softworks/lumen/pull/1395))
- *(events)* allow EventEmitter to be called without new ([#1391](https://github.com/lucid-softworks/lumen/pull/1391))
- *(querystring)* honor default separators, maxKeys and custom coders ([#1375](https://github.com/lucid-softworks/lumen/pull/1375))
- *(node:http)* reject duplicate Content-Length on upgrade responses ([#1361](https://github.com/lucid-softworks/lumen/pull/1361))
- *(url)* apply the missing URL setters and ignore invalid values ([#1379](https://github.com/lucid-softworks/lumen/pull/1379))
- *(process)* send the requested signal from process.kill ([#1374](https://github.com/lucid-softworks/lumen/pull/1374))
- *(tls)* keep the TLS server test from hanging and load OpenSSL 4 ([#1365](https://github.com/lucid-softworks/lumen/pull/1365))
- *(http)* preserve response header insertion order on the wire ([#1354](https://github.com/lucid-softworks/lumen/pull/1354))
- *(web)* validate WebAssembly data count in section order ([#1385](https://github.com/lucid-softworks/lumen/pull/1385))

### Testing

- *(cli)* accept a connection reset in the TCP listener exit test ([#1422](https://github.com/lucid-softworks/lumen/pull/1422))
- *(async_hooks)* wait for destroy hooks without a 5 ms timer ([#1419](https://github.com/lucid-softworks/lumen/pull/1419))

## [0.1.19](https://github.com/lucid-softworks/lumen/compare/v0.1.18...v0.1.19) - 2026-12-26

### Fixed

- *(web)* share live WebAssembly memory with JavaScript imports ([#1363](https://github.com/lucid-softworks/lumen/pull/1363))

## [0.1.18](https://github.com/lucid-softworks/lumen/compare/v0.1.17...v0.1.18) - 2026-12-26

### Fixed

- *(web)* retire completed Wasm if labels and expose the live store to imports ([#1357](https://github.com/lucid-softworks/lumen/pull/1357))

## [0.1.17](https://github.com/lucid-softworks/lumen/compare/v0.1.16...v0.1.17) - 2026-12-26

### Fixed

- *(web)* install WebAssembly in the current embedded realm ([#1348](https://github.com/lucid-softworks/lumen/pull/1348))

## [0.1.16](https://github.com/lucid-softworks/lumen/compare/v0.1.15...v0.1.16) - 2026-12-26

### Fixed

- *(intl)* localize numbering systems, percent patterns and range markers ([#1312](https://github.com/lucid-softworks/lumen/pull/1312))
- *(intl)* render currency names using the displayed amount ([#1307](https://github.com/lucid-softworks/lumen/pull/1307))
- *(intl)* distinguish regional currency and decimal separators ([#1248](https://github.com/lucid-softworks/lumen/pull/1248))
- *(intl)* use the regional separators for es-MX and it-CH ([#1196](https://github.com/lucid-softworks/lumen/pull/1196))
- *(intl)* label percent, unit and Arabic affixes in formatToParts ([#1167](https://github.com/lucid-softworks/lumen/pull/1167))
- *(intl)* include default eras in English calendar dates ([#1303](https://github.com/lucid-softworks/lumen/pull/1303))
- *(intl)* apply locale-specific letter and accent ordering in Collator ([#1318](https://github.com/lucid-softworks/lumen/pull/1318))
- *(intl)* localize grouping, minus signs and scientific exponents ([#1292](https://github.com/lucid-softworks/lumen/pull/1292))
- *(intl)* defer NumberFormat digit conversion until rounding options are read ([#1291](https://github.com/lucid-softworks/lumen/pull/1291))
- *(intl)* resolve Danish and Turkish plurals and compact units ([#1213](https://github.com/lucid-softworks/lumen/pull/1213))
- *(intl)* join long English dates to times and zones with at ([#1302](https://github.com/lucid-softworks/lumen/pull/1302))
- *(intl)* select plural categories from rounded locale-specific operands ([#1309](https://github.com/lucid-softworks/lumen/pull/1309))
- *(intl)* respect regional currency symbols, placement and minor units ([#1306](https://github.com/lucid-softworks/lumen/pull/1306))
- *(intl)* emit all CLDR unit plural forms and fix placeholder-less unit parts ([#1273](https://github.com/lucid-softworks/lumen/pull/1273))
- *(intl)* render localized Gregorian date and month-year patterns ([#1289](https://github.com/lucid-softworks/lumen/pull/1289))
- *(intl)* localize German weekdays and named-month date order ([#1073](https://github.com/lucid-softworks/lumen/pull/1073))
- *(node)* make recursive copy overwrite policy preserve source data ([#1288](https://github.com/lucid-softworks/lumen/pull/1288))
- *(node)* validate fs callbacks and paths ([#1305](https://github.com/lucid-softworks/lumen/pull/1305))
- *(fs)* preserve Unix buffer paths when copying files ([#1297](https://github.com/lucid-softworks/lumen/pull/1297))
- *(node)* use extended Windows paths for exclusive file copies ([#1314](https://github.com/lucid-softworks/lumen/pull/1314))
- *(assert)* match object members and map entries by structure ([#1247](https://github.com/lucid-softworks/lumen/pull/1247))
- *(node)* clone exclusive macOS copies from regular file descriptors ([#1315](https://github.com/lucid-softworks/lumen/pull/1315))
- *(web)* keep each Set-Cookie value separate in Headers ([#1284](https://github.com/lucid-softworks/lumen/pull/1284))
- *(node)* recognize same-file sharing violations on Windows ([#1313](https://github.com/lucid-softworks/lumen/pull/1313))
- *(node)* recognize readline line terminators ([#1236](https://github.com/lucid-softworks/lumen/pull/1236))
- *(assert)* compare errors, buffers and boxed values in deep equality ([#1183](https://github.com/lucid-softworks/lumen/pull/1183))
- *(assert)* match RegExp fields and reject invalid doesNotThrow matchers ([#1192](https://github.com/lucid-softworks/lumen/pull/1192))
- *(util)* preserve constructor names and symbol visibility in inspect ([#1219](https://github.com/lucid-softworks/lumen/pull/1219))
- *(http)* preserve duplicate fields and join cookies with semicolons ([#1299](https://github.com/lucid-softworks/lumen/pull/1299))
- *(runtime)* preserve clone identity and serialize boxed values and array keys ([#1311](https://github.com/lucid-softworks/lumen/pull/1311))
- *(web)* clone wrapper objects and named array properties ([#1212](https://github.com/lucid-softworks/lumen/pull/1212))
- *(web)* inspect Headers without exposing the backing map ([#1295](https://github.com/lucid-softworks/lumen/pull/1295))
- *(web)* keep Headers iteration live across mutations ([#1296](https://github.com/lucid-softworks/lumen/pull/1296))
- *(web)* consume WebAssembly custom sections within their declared bounds ([#1344](https://github.com/lucid-softworks/lumen/pull/1344))
- *(web)* parse IPv4 numbers and decode ASCII special hosts ([#1216](https://github.com/lucid-softworks/lumen/pull/1216))

### Testing

- *(engine)* cover typed array offsets and BigInt assignment ([#1144](https://github.com/lucid-softworks/lumen/pull/1144))

## [0.1.15](https://github.com/lucid-softworks/lumen/compare/v0.1.14...v0.1.15) - 2026-12-26

### Added

- *(cli)* bundle JavaScript and TypeScript, compile standalone apps and speed up parsing ([#784](https://github.com/lucid-softworks/lumen/pull/784))
- *(lumen)* add engine async context and node async hooks ([#720](https://github.com/lucid-softworks/lumen/pull/720))

### Fixed

- *(runtime)* resolve ESM specifiers with query or fragment strings ([#757](https://github.com/lucid-softworks/lumen/pull/757))
- *(global)* keep surrogates and signed escapes in unescape ([#1330](https://github.com/lucid-softworks/lumen/pull/1330))
- *(string)* accept a primitive raw value in String.raw ([#1332](https://github.com/lucid-softworks/lumen/pull/1332))
- *(object)* read typed array elements as descriptors in defineProperties ([#1331](https://github.com/lucid-softworks/lumen/pull/1331))
- *(string)* wrap a split limit of 2 ** 63 or more ([#1329](https://github.com/lucid-softworks/lumen/pull/1329))
- *(array)* treat a fromIndex between -1 and 0 as 0 in includes ([#1328](https://github.com/lucid-softworks/lumen/pull/1328))
- *(intl)* preserve location names for long time zone labels ([#1308](https://github.com/lucid-softworks/lumen/pull/1308))
- *(intl)* distinguish Adar II and order English Hebrew dates day first ([#1304](https://github.com/lucid-softworks/lumen/pull/1304))
- *(intl)* position weekdays in partial US English dates ([#1301](https://github.com/lucid-softworks/lumen/pull/1301))
- *(intl)* apply trailingZeroDisplay in NumberFormat ([#1286](https://github.com/lucid-softworks/lumen/pull/1286))
- *(intl)* drop the comma between a month name and a year ([#1285](https://github.com/lucid-softworks/lumen/pull/1285))
- *(bench)* expose snapshot decoding in non-test bench builds ([#1239](https://github.com/lucid-softworks/lumen/pull/1239))
- *(intl)* order extended Latin letters by collation weight ([#1233](https://github.com/lucid-softworks/lumen/pull/1233))
- *(intl)* expand Swedish thorn in collation ([#1207](https://github.com/lucid-softworks/lumen/pull/1207))
- *(engine)* stop radix fractions at the precision of the number ([#1205](https://github.com/lucid-softworks/lumen/pull/1205))
- *(intl)* format longOffset using localized numeric GMT offsets ([#1199](https://github.com/lucid-softworks/lumen/pull/1199))
- *(intl)* round before selecting the PluralRules category ([#1185](https://github.com/lucid-softworks/lumen/pull/1185))
- *(intl)* place the currency symbol and group digits as Spanish and Italian do ([#1142](https://github.com/lucid-softworks/lumen/pull/1142))
- *(engine)* reject impossible dates and read mail dates in new Date ([#1120](https://github.com/lucid-softworks/lumen/pull/1120))
- *(lexer)* recognize regex literals after async function declarations ([#1227](https://github.com/lucid-softworks/lumen/pull/1227))
- *(regexp)* compile large grouped quantifiers as counted loops ([#1218](https://github.com/lucid-softworks/lumen/pull/1218))
- *(jit)* preserve wide constructor instruction indices on x86-64 ([#1209](https://github.com/lucid-softworks/lumen/pull/1209))
- *(intl)* sort ß, ł, æ and similar letters like Node ([#1194](https://github.com/lucid-softworks/lumen/pull/1194))
- *(intl)* label time zones with the offset at the formatted date ([#1169](https://github.com/lucid-softworks/lumen/pull/1169))
- *(intl)* format Swahili units and currency spacing ([#1174](https://github.com/lucid-softworks/lumen/pull/1174))
- *(intl)* use en-001 list patterns outside American English ([#1176](https://github.com/lucid-softworks/lumen/pull/1176))

### Testing

- *(jit)* measure controlled and uncontrolled array searches ([#1238](https://github.com/lucid-softworks/lumen/pull/1238))

## [0.1.14](https://github.com/lucid-softworks/lumen/compare/v0.1.13...v0.1.14) - 2026-12-25

### Added

- *(embed)* allow hosts to install a native import.meta.resolve ([#1171](https://github.com/lucid-softworks/lumen/pull/1171))

### Fixed

- *(intl)* use CLDR date order for dateStyle and numeric dates ([#1168](https://github.com/lucid-softworks/lumen/pull/1168))
- *(engine)* drop long closure, bound function, and proxy chains iteratively ([#1165](https://github.com/lucid-softworks/lumen/pull/1165))
- *(math)* avoid overflow and underflow in Math.hypot ([#1153](https://github.com/lucid-softworks/lumen/pull/1153))
- *(engine)* truncate the repeat count before the range check ([#1164](https://github.com/lucid-softworks/lumen/pull/1164))
- *(engine)* write typed array elements in JSON.stringify ([#1161](https://github.com/lucid-softworks/lumen/pull/1161))
- *(jit)* collect cycles in loops without calls ([#1149](https://github.com/lucid-softworks/lumen/pull/1149))
- *(intl)* tell the E of a currency code from an exponent ([#1160](https://github.com/lucid-softworks/lumen/pull/1160))
- *(object)* copy typed array integer-indexed properties ([#1154](https://github.com/lucid-softworks/lumen/pull/1154))
- *(node)* round-trip file paths through pathToFileURL and fileURLToPath ([#809](https://github.com/lucid-softworks/lumen/pull/809))
- *(intl)* format relative times in the requested language ([#1143](https://github.com/lucid-softworks/lumen/pull/1143))
- *(engine)* drop long prototype chains without recursion ([#1124](https://github.com/lucid-softworks/lumen/pull/1124))
- *(engine)* read a compiled generator's own name from its scope ([#1113](https://github.com/lucid-softworks/lumen/pull/1113))
- *(engine)* preserve large integers in nondecimal radix strings ([#1074](https://github.com/lucid-softworks/lumen/pull/1074))
- *(intl)* format Swahili compact notation ([#1015](https://github.com/lucid-softworks/lumen/pull/1015))
- *(intl)* format large BigInts with all their digits ([#1126](https://github.com/lucid-softworks/lumen/pull/1126))
- *(engine)* round exact ties up in toPrecision ([#1072](https://github.com/lucid-softworks/lumen/pull/1072))
- *(engine)* freeze and seal with internal descriptor records ([#1089](https://github.com/lucid-softworks/lumen/pull/1089))
- *(engine)* join surrogate halves in String.raw and JSON indentation ([#1076](https://github.com/lucid-softworks/lumen/pull/1076))
- *(engine)* convert Object.create descriptors as they are read ([#1077](https://github.com/lucid-softworks/lumen/pull/1077))
- *(engine)* match lone surrogates inside pairs in split and replace ([#1075](https://github.com/lucid-softworks/lumen/pull/1075))
- *(intl)* use each language's list patterns in ListFormat ([#1141](https://github.com/lucid-softworks/lumen/pull/1141))
- *(engine)* share host module sources across import phases ([#1136](https://github.com/lucid-softworks/lumen/pull/1136))
- *(intl)* honor regional week and hour-cycle preferences ([#1132](https://github.com/lucid-softworks/lumen/pull/1132))
- *(engine)* preserve existing binding attributes during eval function instantiation ([#1131](https://github.com/lucid-softworks/lumen/pull/1131))
- *(engine)* allow Annex B promotion to implicit arguments ([#1130](https://github.com/lucid-softworks/lumen/pull/1130))
- *(intl)* use Arabic unit-list separators ([#1129](https://github.com/lucid-softworks/lumen/pull/1129))
- *(engine)* skip eval block function promotion across lexical bindings ([#1128](https://github.com/lucid-softworks/lumen/pull/1128))
- *(intl)* respect regional calendar preferences in Intl.Locale ([#1127](https://github.com/lucid-softworks/lumen/pull/1127))
- *(engine)* collect cycles in bytecode loops without calls ([#1122](https://github.com/lucid-softworks/lumen/pull/1122))
- *(engine)* throw when padding passes the string limit ([#1118](https://github.com/lucid-softworks/lumen/pull/1118))
- *(parser)* accept for await inside another loop ([#1116](https://github.com/lucid-softworks/lumen/pull/1116))
- keep a function's strictness after await and yield ([#1114](https://github.com/lucid-softworks/lumen/pull/1114))
- *(intl)* use root collations for unsupported locales ([#1111](https://github.com/lucid-softworks/lumen/pull/1111))
- *(engine)* initialize instances constructed by static initializers ([#1108](https://github.com/lucid-softworks/lumen/pull/1108))
- *(intl)* accept BigInt in PluralRules select and selectRange ([#1101](https://github.com/lucid-softworks/lumen/pull/1101))
- *(engine)* hide iterator helper state from scripts ([#1100](https://github.com/lucid-softworks/lumen/pull/1100))
- *(engine)* check proxy descriptors completed and in spec order ([#1088](https://github.com/lucid-softworks/lumen/pull/1088))
- *(parser)* read local bindings named undefined ([#1071](https://github.com/lucid-softworks/lumen/pull/1071))
- *(engine)* box primitive with-statement receivers ([#1107](https://github.com/lucid-softworks/lumen/pull/1107))
- *(intl)* report Arabic and Hindi locale numbering preferences ([#1106](https://github.com/lucid-softworks/lumen/pull/1106))
- *(intl)* validate Temporal era fields before resolving identifiers ([#1104](https://github.com/lucid-softworks/lumen/pull/1104))
- *(intl)* use contextual ListFormat conjunctions ([#1103](https://github.com/lucid-softworks/lumen/pull/1103))
- *(engine)* handle large array-like lengths in Array.prototype.at ([#1092](https://github.com/lucid-softworks/lumen/pull/1092))
- *(cli)* show source locations and stack frames for file errors ([#1102](https://github.com/lucid-softworks/lumen/pull/1102))
- *(intl)* resolve Intl.Locale text direction from the script ([#1099](https://github.com/lucid-softworks/lumen/pull/1099))
- *(engine)* read property descriptors before defining on a proxy ([#1098](https://github.com/lucid-softworks/lumen/pull/1098))
- *(engine)* check the receiver kind in Map and Set iterator next ([#1097](https://github.com/lucid-softworks/lumen/pull/1097))
- *(engine)* accept radix literals wider than 64 bits ([#1081](https://github.com/lucid-softworks/lumen/pull/1081))
- *(engine)* convert Reflect.getOwnPropertyDescriptor's key once ([#1080](https://github.com/lucid-softworks/lumen/pull/1080))
- *(intl)* format compact notation from CLDR patterns ([#1011](https://github.com/lucid-softworks/lumen/pull/1011))
- *(engine)* grow SharedArrayBuffer memory with its byte length ([#1010](https://github.com/lucid-softworks/lumen/pull/1010))
- *(intl)* format narrow English weekdays as a single letter ([#1095](https://github.com/lucid-softworks/lumen/pull/1095))

### Performance

- *(jit)* accelerate numeric loops over typed arrays and dense maps on x64 ([#1105](https://github.com/lucid-softworks/lumen/pull/1105))

### Testing

- *(snapshot)* round-trip every embedded web glue script ([#789](https://github.com/lucid-softworks/lumen/pull/789))
- *(engine)* cover live descriptor changes during Object.assign ([#1049](https://github.com/lucid-softworks/lumen/pull/1049))
- *(engine)* cover inherited TypedArray values in array iterators ([#1110](https://github.com/lucid-softworks/lumen/pull/1110))

## [0.1.13](https://github.com/lucid-softworks/lumen/compare/v0.1.12...v0.1.13) - 2026-12-23

### Added

- *(engine)* support RegExp buffer boundaries in Unicode modes ([#1031](https://github.com/lucid-softworks/lumen/pull/1031))
- *(engine)* implement Iterator.prototype.join ([#1022](https://github.com/lucid-softworks/lumen/pull/1022))
- *(engine)* implement Iterator.prototype.includes ([#1018](https://github.com/lucid-softworks/lumen/pull/1018))
- *(engine)* implement Iterator.prototype.windows ([#1017](https://github.com/lucid-softworks/lumen/pull/1017))
- *(engine)* implement Iterator.prototype.chunks ([#1012](https://github.com/lucid-softworks/lumen/pull/1012))

### Fixed

- *(parser)* reject escaped resource declaration keywords ([#1093](https://github.com/lucid-softworks/lumen/pull/1093))
- *(parser)* reject a var that redeclares a destructured catch binding ([#1090](https://github.com/lucid-softworks/lumen/pull/1090))
- *(engine)* read newTarget.prototype before validating Array length ([#1087](https://github.com/lucid-softworks/lumen/pull/1087))
- *(engine)* infer anonymous class names from computed property keys ([#1086](https://github.com/lucid-softworks/lumen/pull/1086))
- *(engine)* stop TypedArray prototype lookup on canonical numeric keys ([#1085](https://github.com/lucid-softworks/lumen/pull/1085))
- *(engine)* respect target Symbol.hasInstance on bound functions ([#1084](https://github.com/lucid-softworks/lumen/pull/1084))
- *(engine)* dispose using declarations in catch blocks ([#1083](https://github.com/lucid-softworks/lumen/pull/1083))
- *(engine)* reject invalid ownKeys entries as they are read ([#1082](https://github.com/lucid-softworks/lumen/pull/1082))
- *(engine)* keep boxed receiver when copying Array.slice elements ([#1064](https://github.com/lucid-softworks/lumen/pull/1064))
- *(engine)* reject writes to own string character properties ([#1063](https://github.com/lucid-softworks/lumen/pull/1063))
- *(engine)* preserve receiver for tagged template references ([#1054](https://github.com/lucid-softworks/lumen/pull/1054))
- *(engine)* list typed array indices through proxies without ownKeys trap ([#857](https://github.com/lucid-softworks/lumen/pull/857))
- *(engine)* reject arguments in direct eval inside class static blocks ([#1078](https://github.com/lucid-softworks/lumen/pull/1078))
- *(engine)* preserve unmapped arguments for missing duplicate parameters ([#1060](https://github.com/lucid-softworks/lumen/pull/1060))
- *(engine)* round long hex, octal and binary strings once ([#1070](https://github.com/lucid-softworks/lumen/pull/1070))
- *(engine)* resolve object-rest assignment target before copying ([#1065](https://github.com/lucid-softworks/lumen/pull/1065))
- *(engine)* let a disposal error replace break, continue and return ([#1062](https://github.com/lucid-softworks/lumen/pull/1062))
- *(engine)* run finally when the catch parameter throws ([#1061](https://github.com/lucid-softworks/lumen/pull/1061))
- *(engine)* enforce Array.of element and length writes ([#1059](https://github.com/lucid-softworks/lumen/pull/1059))
- *(parser)* reject escaped auto-accessor keywords ([#1058](https://github.com/lucid-softworks/lumen/pull/1058))
- *(intl)* preserve explicitly empty locale preferences ([#1053](https://github.com/lucid-softworks/lumen/pull/1053))
- *(engine)* check nested proxy own keys without skipping traps ([#1052](https://github.com/lucid-softworks/lumen/pull/1052))
- *(engine)* preserve array length frozen during coercion ([#1051](https://github.com/lucid-softworks/lumen/pull/1051))
- *(engine)* accept the WSpace alias in Unicode property escapes ([#1050](https://github.com/lucid-softworks/lumen/pull/1050))
- *(date)* snapshot setYear receiver before coercion ([#1047](https://github.com/lucid-softworks/lumen/pull/1047))
- *(intl)* canonicalize collation option case ([#1045](https://github.com/lucid-softworks/lumen/pull/1045))
- *(intl)* reject always display for fractional duration units ([#1043](https://github.com/lucid-softworks/lumen/pull/1043))
- *(engine)* recheck descriptors while assigning properties ([#1044](https://github.com/lucid-softworks/lumen/pull/1044))
- *(temporal)* preserve calendar annotations in JSON ([#1042](https://github.com/lucid-softworks/lumen/pull/1042))
- *(engine)* honor immutable typed array index descriptors ([#1056](https://github.com/lucid-softworks/lumen/pull/1056))
- *(engine)* convert String wrapper receivers with ToString ([#1046](https://github.com/lucid-softworks/lumen/pull/1046))
- *(engine)* ignore extra arguments to SuppressedError ([#1034](https://github.com/lucid-softworks/lumen/pull/1034))
- *(engine)* round ZonedDateTime instants before formatting local time ([#1040](https://github.com/lucid-softworks/lumen/pull/1040))
- *(engine)* skip element reads in array key iterators ([#1037](https://github.com/lucid-softworks/lumen/pull/1037))
- *(engine)* share RegExp indices between named and numbered captures ([#1036](https://github.com/lucid-softworks/lumen/pull/1036))
- *(intl)* validate Collator collation before reading numeric ([#1035](https://github.com/lucid-softworks/lumen/pull/1035))
- *(engine)* preserve U+0085 in JavaScript string trimming ([#1033](https://github.com/lucid-softworks/lumen/pull/1033))
- *(intl)* render the first Reiwa year in Japanese full dates ([#1030](https://github.com/lucid-softworks/lumen/pull/1030))
- *(engine)* accept objects that convert to a BigInt in Number() ([#1026](https://github.com/lucid-softworks/lumen/pull/1026))
- *(engine)* validate midnight when converting Temporal.PlainDate to PlainDateTime ([#1038](https://github.com/lucid-softworks/lumen/pull/1038))
- *(engine)* preserve matching promise identity in Promise.try ([#1029](https://github.com/lucid-softworks/lumen/pull/1029))
- *(engine)* reject unsafe finite limits in Iterator take and drop ([#1028](https://github.com/lucid-softworks/lumen/pull/1028))
- *(engine)* skip value getters for results discarded by Iterator.prototype.drop ([#1027](https://github.com/lucid-softworks/lumen/pull/1027))
- *(engine)* use the shared iterator helper prototype for Iterator.concat ([#1025](https://github.com/lucid-softworks/lumen/pull/1025))
- *(engine)* return zero for detached or out-of-bounds DataView metadata ([#1024](https://github.com/lucid-softworks/lumen/pull/1024))
- *(engine)* report RangeError for Atomics indices lost during resize ([#1023](https://github.com/lucid-softworks/lumen/pull/1023))
- *(engine)* propagate errors from resolved bindings in typeof ([#1021](https://github.com/lucid-softworks/lumen/pull/1021))
- *(engine)* throw before converting the key in delete null[key] ([#1020](https://github.com/lucid-softworks/lumen/pull/1020))
- *(parser)* reject anonymous class declarations ([#1019](https://github.com/lucid-softworks/lumen/pull/1019))
- *(workspace)* restore formatting and strict Clippy checks on Rust 1.99.1 ([#1013](https://github.com/lucid-softworks/lumen/pull/1013))
- *(engine)* reject dynamic imports of members of errored cycles ([#1008](https://github.com/lucid-softworks/lumen/pull/1008))
- *(intl)* drop Greek accents and breathings in el uppercasing ([#1009](https://github.com/lucid-softworks/lumen/pull/1009))
- *(intl)* use Japanese unit list patterns ([#1006](https://github.com/lucid-softworks/lumen/pull/1006))
- *(engine)* call the groupBy callback while iterating ([#1005](https://github.com/lucid-softworks/lumen/pull/1005))
- *(engine)* use the iterator of an array when spreading arguments ([#1004](https://github.com/lucid-softworks/lumen/pull/1004))
- *(engine)* keep the arguments object in compiled generators ([#1003](https://github.com/lucid-softworks/lumen/pull/1003))
- *(engine)* run the deleteProperty trap for delete inside with ([#1002](https://github.com/lucid-softworks/lumen/pull/1002))
- *(engine)* convert arrays that contain themselves to strings ([#1001](https://github.com/lucid-softworks/lumen/pull/1001))
- *(runtime)* settle Atomics.waitAsync from the event loop ([#773](https://github.com/lucid-softworks/lumen/pull/773))

### Performance

- *(engine)* avoid allocating in Math.max ([#898](https://github.com/lucid-softworks/lumen/pull/898))

## [0.1.12](https://github.com/lucid-softworks/lumen/compare/v0.1.11...v0.1.12) - 2026-12-23

### Added

- *(intl)* support Kurdish date and number formats and ku collation ([#874](https://github.com/lucid-softworks/lumen/pull/874))
- *(node)* sample CPU stacks and heap allocations in live workers ([#856](https://github.com/lucid-softworks/lumen/pull/856))

### Fixed

- *(engine)* scope ARM64 JIT helpers and preserve Rust 1.88 epoch updates ([#887](https://github.com/lucid-softworks/lumen/pull/887))
- *(engine)* make Object.hasOwn use the full own-property lookup ([#808](https://github.com/lucid-softworks/lumen/pull/808))
- *(node)* run synchronous loader hooks for dynamic imports ([#834](https://github.com/lucid-softworks/lumen/pull/834))
- *(runtime)* lower JSX with the tsconfig's jsxFactory ([#740](https://github.com/lucid-softworks/lumen/pull/740))
- *(console)* format global console arguments like util.format ([#723](https://github.com/lucid-softworks/lumen/pull/723))
- *(jit)* do not drop a thrown value twice when a for-of body with a pattern throws ([#781](https://github.com/lucid-softworks/lumen/pull/781))
- *(runtime)* resolve bun and bun:sqlite ES module imports ([#749](https://github.com/lucid-softworks/lumen/pull/749))
- *(node)* inspect null-prototype Map, Set and ArrayBuffer via internal slots ([#699](https://github.com/lucid-softworks/lumen/pull/699))
- *(esm)* identify dot directory imports from file URLs ([#725](https://github.com/lucid-softworks/lumen/pull/725))
- *(vm)* expose a stable context global with accurate property membership ([#715](https://github.com/lucid-softworks/lumen/pull/715))
- *(esm)* include failing statements and importing modules in error stacks ([#711](https://github.com/lucid-softworks/lumen/pull/711))

### Performance

- *(jit)* bound numeric array search fusion between cancellation polls ([#883](https://github.com/lucid-softworks/lumen/pull/883))
- *(embed)* cache same-realm native callbacks and speed up typed resource lookups ([#817](https://github.com/lucid-softworks/lumen/pull/817))
- *(engine)* read numeric ASCII string indices without key conversion ([#821](https://github.com/lucid-softworks/lumen/pull/821))
- *(engine)* build dense numeric arrays and JIT mirrors in bulk ([#823](https://github.com/lucid-softworks/lumen/pull/823))
- *(engine)* batch array spread ticks between GC polls ([#819](https://github.com/lucid-softworks/lumen/pull/819))
- *(engine)* reuse validated dictionary slots for computed overwrites ([#818](https://github.com/lucid-softworks/lumen/pull/818))
- *(engine)* enable guarded string reductions in controlled and multi-realm execution ([#806](https://github.com/lucid-softworks/lumen/pull/806))
- *(engine)* optimize guarded string reductions over dense arrays ([#804](https://github.com/lucid-softworks/lumen/pull/804))
- *(engine)* specialize ARM64 property access and streamline JSON ([#803](https://github.com/lucid-softworks/lumen/pull/803))
- *(runtime)* share the event loop and batch cancellable immediates ([#786](https://github.com/lucid-softworks/lumen/pull/786))

### Testing

- *(host)* run embed-only GC regressions in workspace CI ([#884](https://github.com/lucid-softworks/lumen/pull/884))

## [0.1.11](https://github.com/lucid-softworks/lumen/compare/v0.1.10...v0.1.11) - 2026-12-22

### Added

- *(lumen)* trace host resources and isolate module state by realm ([#689](https://github.com/lucid-softworks/lumen/pull/689))
- *(lumen)* support nested execution deadlines and host cancellation ([#688](https://github.com/lucid-softworks/lumen/pull/688))
- *(module)* register asynchronous hooks for dynamic imports ([#620](https://github.com/lucid-softworks/lumen/pull/620))

### Fixed

- *(vm)* distinguish missing identifiers from undefined sandbox properties ([#696](https://github.com/lucid-softworks/lumen/pull/696))
- *(esm)* discover named exports from literal CommonJS require spreads ([#693](https://github.com/lucid-softworks/lumen/pull/693))
- *(vm)* publish script functions and reject conflicting lexical declarations ([#682](https://github.com/lucid-softworks/lumen/pull/682))
- *(vm)* keep dynamic import callbacks in the evaluated lexical scope ([#676](https://github.com/lucid-softworks/lumen/pull/676))
- *(intl)* format long Chinese and Japanese Gregorian dates year first ([#666](https://github.com/lucid-softworks/lumen/pull/666))
- *(engine)* qualify class method frames in error stacks ([#641](https://github.com/lucid-softworks/lumen/pull/641))
- *(intl)* use zero default fraction digits for AFN ([#612](https://github.com/lucid-softworks/lumen/pull/612))
- *(cjs)* avoid detecting the main thread as a web worker ([#611](https://github.com/lucid-softworks/lumen/pull/611))

### Performance

- *(engine)* streamline numeric substring calls on ASCII strings ([#652](https://github.com/lucid-softworks/lumen/pull/652))
- *(engine)* copy large array spreads through packed storage ([#597](https://github.com/lucid-softworks/lumen/pull/597))
- *(engine)* reclaim deleted Map prefixes during FIFO eviction ([#579](https://github.com/lucid-softworks/lumen/pull/579))
- *(engine)* borrow computed string keys for object overwrites ([#527](https://github.com/lucid-softworks/lumen/pull/527))
- *(engine)* reuse the prefix shape after a matching tail delete ([#535](https://github.com/lucid-softworks/lumen/pull/535))
- *(engine)* dispatch ordinary getters after one prototype walk ([#513](https://github.com/lucid-softworks/lumen/pull/513))
- *(engine)* forward implicit typed array species constructors directly ([#515](https://github.com/lucid-softworks/lumen/pull/515))
- *(engine)* update array integrity flags in place ([#514](https://github.com/lucid-softworks/lumen/pull/514))
- *(engine)* bulk fill non-shared byte views ([#512](https://github.com/lucid-softworks/lumen/pull/512))

### Testing

- *(engine)* track array fill and seal costs side by side ([#634](https://github.com/lucid-softworks/lumen/pull/634))

## [0.1.10](https://github.com/lucid-softworks/lumen/compare/v0.1.9...v0.1.10) - 2026-12-21

### Fixed

- *(lumen)* preserve async caller names across await and forwarding ([#422](https://github.com/lucid-softworks/lumen/pull/422))

## [0.1.9](https://github.com/lucid-softworks/lumen/compare/v0.1.8...v0.1.9) - 2026-12-21

### Added

- *(cli)* install npm packages from a shared content-addressed store ([#146](https://github.com/lucid-softworks/lumen/pull/146))

### Changed

- *(lumen)* run RegExp backtracking on a bounded heap stack ([#157](https://github.com/lucid-softworks/lumen/pull/157))

### Fixed

- *(node)* honor prepareStackTrace for ordinary errors ([#235](https://github.com/lucid-softworks/lumen/pull/235))
- *(bun)* include global retaining paths in V8 heap snapshots ([#438](https://github.com/lucid-softworks/lumen/pull/438))
- *(node)* enforce vm deadlines during loops and RegExp backtracking ([#419](https://github.com/lucid-softworks/lumen/pull/419))
- *(lumen)* make JSON.stringify and deep object drops iterative ([#393](https://github.com/lucid-softworks/lumen/pull/393))
- *(runtime)* interrupt busy JS and Wasm on Worker.terminate() ([#352](https://github.com/lucid-softworks/lumen/pull/352))
- *(node)* honor constructorOpt in Error.captureStackTrace ([#300](https://github.com/lucid-softworks/lumen/pull/300))
- *(lumen)* release WeakRef targets between turns ([#263](https://github.com/lucid-softworks/lumen/pull/263))
- *(intl)* keep Havana on UTC-04 during winter 2026–27 ([#232](https://github.com/lucid-softworks/lumen/pull/232))
- *(bun)* account for file payloads in memory estimates ([#240](https://github.com/lucid-softworks/lumen/pull/240))
- *(lumen)* skip singleton sort access and recheck typed array deletions ([#159](https://github.com/lucid-softworks/lumen/pull/159))
- *(runtime)* strip TypeScript types when loading ES modules ([#149](https://github.com/lucid-softworks/lumen/pull/149))
- *(lumen)* propagate RegExp exhaustion across a complete search ([#156](https://github.com/lucid-softworks/lumen/pull/156))
- *(lumen)* bound RegExp nesting and aggregate compiler work ([#155](https://github.com/lucid-softworks/lumen/pull/155))
- *(lumen)* saturate decimal RegExp escapes before capture lookup ([#154](https://github.com/lucid-softworks/lumen/pull/154))
- *(lumen)* parse slashes, nested function bodies and object rest in context ([#148](https://github.com/lucid-softworks/lumen/pull/148))
- *(lumen)* restore regex captures on backtracking and validate quantifiers ([#147](https://github.com/lucid-softworks/lumen/pull/147))
- *(lumen)* check live Set membership in isDisjointFrom ([#144](https://github.com/lucid-softworks/lumen/pull/144))
- *(lumen)* reclaim cycles through proxy targets and handlers ([#140](https://github.com/lucid-softworks/lumen/pull/140))

### Performance

- *(lumen)* collect match ranges for capture-free RegExp callbacks ([#301](https://github.com/lucid-softworks/lumen/pull/301))
- *(lumen)* avoid shifting indexed named properties on front deletion ([#420](https://github.com/lucid-softworks/lumen/pull/420))
- *(node)* reduce vm sandbox lookup overhead with native traps ([#423](https://github.com/lucid-softworks/lumen/pull/423))
- *(lumen)* slice non-ASCII strings by copying their UTF-8 ([#168](https://github.com/lucid-softworks/lumen/pull/168))
- *(lumen)* run sync generators on the bytecode VM ([#163](https://github.com/lucid-softworks/lumen/pull/163))
- *(lumen)* shift push-built arrays without the generic path ([#164](https://github.com/lucid-softworks/lumen/pull/164))
- *(zlib)* accelerate synchronous DEFLATE codecs and validate stream checksums ([#161](https://github.com/lucid-softworks/lumen/pull/161))
- *(lumen)* reuse merge sort scratch space and streamline typed array comparisons ([#160](https://github.com/lucid-softworks/lumen/pull/160))
- *(lumen)* speed up object enumeration, dense iteration and record allocation ([#138](https://github.com/lucid-softworks/lumen/pull/138))

## [0.1.8](https://github.com/lucid-softworks/lumen/compare/v0.1.7...v0.1.8) - 2026-12-20

### Fixed

- *(vm)* retain property names in the shared stub cache ([#132](https://github.com/lucid-softworks/lumen/pull/132))
- *(runtime)* resolve six application and runtime benchmark failures ([#128](https://github.com/lucid-softworks/lumen/pull/128))

### Other

- *(lumen)* compile more lexical operations and skip small-scope misses ([#137](https://github.com/lucid-softworks/lumen/pull/137))
- *(runtime)* speed up typed array searches, streams and event callbacks ([#136](https://github.com/lucid-softworks/lumen/pull/136))
- *(promise)* reduce reaction and Promise.all overhead and compact numeric chains ([#135](https://github.com/lucid-softworks/lumen/pull/135))
- *(lumen)* speed up private field methods, dense unshift and array searches ([#134](https://github.com/lucid-softworks/lumen/pull/134))
- *(lumen)* speed up dense array mapping and numeric for-of loops ([#131](https://github.com/lucid-softworks/lumen/pull/131))
- *(crypto)* accelerate SHA-256 and Ed25519 without new dependencies ([#130](https://github.com/lucid-softworks/lumen/pull/130))
- *(lumen)* reduce TypeScript transpilation overhead ([#129](https://github.com/lucid-softworks/lumen/pull/129))
- *(lumen)* optimize directly awaited numeric functions and local classes ([#127](https://github.com/lucid-softworks/lumen/pull/127))
- *(runtime)* reduce JS and Node-API overhead in Vite builds ([#125](https://github.com/lucid-softworks/lumen/pull/125))

## [0.1.7](https://github.com/lucid-softworks/lumen/compare/v0.1.6...v0.1.7) - 2026-12-18

### Added

- *(lumen)* add standalone builds and native ahead-of-time compilation ([#122](https://github.com/lucid-softworks/lumen/pull/122))
- *(runtime)* support Windows TLS, selected built-ins and module exports ([#118](https://github.com/lucid-softworks/lumen/pull/118))

### Fixed

- *(runtime)* run Vite 8 React builds through Rolldown ([#124](https://github.com/lucid-softworks/lumen/pull/124))
- *(lumen)* drain long microtask chains to completion ([#111](https://github.com/lucid-softworks/lumen/pull/111))
- *(lumen)* preserve loop-head bindings and accelerate x64 typed-array and bitwise operations ([#108](https://github.com/lucid-softworks/lumen/pull/108))

### Other

- *(lumen)* inline guarded native methods and unbox indexed loops ([#123](https://github.com/lucid-softworks/lumen/pull/123))
- *(lumen)* fuse guarded dense integer array operations and reductions ([#121](https://github.com/lucid-softworks/lumen/pull/121))
- *(lumen)* accelerate image blur and typed array construction ([#120](https://github.com/lucid-softworks/lumen/pull/120))
- *(lumen)* port JIT fast paths to Windows, macOS and ARM64 ([#119](https://github.com/lucid-softworks/lumen/pull/119))
- *(lumen)* compile local pair assignments and fold modular array loops ([#116](https://github.com/lucid-softworks/lumen/pull/116))
- *(cli)* reduce startup time by indexing embedded snapshots at build time ([#117](https://github.com/lucid-softworks/lumen/pull/117))
- *(lumen)* accelerate affine BigInt loops and single-limb operations ([#113](https://github.com/lucid-softworks/lumen/pull/113))
- *(lumen)* optimize numeric closure loops in the Linux x64 JIT ([#114](https://github.com/lucid-softworks/lumen/pull/114))
- *(lumen)* collapse counted 32-bit affine loops in bytecode and x64 JIT ([#112](https://github.com/lucid-softworks/lumen/pull/112))
- *(lumen)* validate indexed RegExp inputs by storage mode ([#109](https://github.com/lucid-softworks/lumen/pull/109))
- *(lumen)* finish Web Tooling by reclaiming weak graphs and reducing dispatch and copy costs ([#106](https://github.com/lucid-softworks/lumen/pull/106))
- *(lumen)* lower guarded numeric fills and strided array reads on x64 ([#100](https://github.com/lucid-softworks/lumen/pull/100))
- *(lumen)* reuse global string buffers and accelerate guarded x64 text operations ([#104](https://github.com/lucid-softworks/lumen/pull/104))
- *(lumen)* speed up indexed mutation, integer views and string operations ([#99](https://github.com/lucid-softworks/lumen/pull/99))
- *(lumen)* optimize x64 field access, numeric calls and argument forwarding ([#102](https://github.com/lucid-softworks/lumen/pull/102))
- *(lumen)* streamline typed element access and computed calls on x64 ([#107](https://github.com/lucid-softworks/lumen/pull/107))
- *(lumen)* lower guarded numeric TypedArray operations and loops on x64 ([#105](https://github.com/lucid-softworks/lumen/pull/105))
- *(lumen)* reuse field creation checks, specialize x64 reads and combine GC passes ([#103](https://github.com/lucid-softworks/lumen/pull/103))
- *(lumen)* compile guarded nested numeric array loops on Linux x64 ([#101](https://github.com/lucid-softworks/lumen/pull/101))
- *(lumen)* reuse x64 private-region receiver checks and forward equality operands ([#96](https://github.com/lucid-softworks/lumen/pull/96))
- *(lumen)* write text bytecode registers as single tagged words ([#97](https://github.com/lucid-softworks/lumen/pull/97))
- *(lumen)* reuse guarded private graph setup across x64 calls ([#98](https://github.com/lucid-softworks/lumen/pull/98))
- *(lumen)* reuse guarded addresses in x64 graph traversals ([#94](https://github.com/lucid-softworks/lumen/pull/94))
- *(lumen)* preserve numeric temporaries across x64 indexed loop backedges ([#95](https://github.com/lucid-softworks/lumen/pull/95))
- *(lumen)* keep precompiled loop stages eligible for guarded x64 inlining ([#92](https://github.com/lucid-softworks/lumen/pull/92))
- *(lumen)* reduce x64 private-region frame traffic and closure overhead ([#93](https://github.com/lucid-softworks/lumen/pull/93))
- *(lumen)* speed up x64 TypeScript transpilation and collect cycles through Map and Set ([#90](https://github.com/lucid-softworks/lumen/pull/90))
- *(lumen)* speed up lexical reads, prototype lookups and closures on x64 ([#88](https://github.com/lucid-softworks/lumen/pull/88))
- *(lumen)* speed up Acorn parsing with x64 JIT and allocation improvements ([#89](https://github.com/lucid-softworks/lumen/pull/89))
- *(lumen)* preserve inner loops in guarded x64 method pipelines ([#87](https://github.com/lucid-softworks/lumen/pull/87))
- *(lumen)* inline guarded closure reads and accelerate array searches on Linux x64 ([#86](https://github.com/lucid-softworks/lumen/pull/86))
- *(lumen)* speed up JSON serialization and x64 JIT calls ([#85](https://github.com/lucid-softworks/lumen/pull/85))
- *(lumen)* speed up RegExp splitting, literal replacement and string joins ([#84](https://github.com/lucid-softworks/lumen/pull/84))
- *(lumen)* compile private object graphs and guarded reductions on Linux x64 ([#81](https://github.com/lucid-softworks/lumen/pull/81))
- *(lumen)* speed up repeated global RegExp searches and capture collection ([#83](https://github.com/lucid-softworks/lumen/pull/83))
- *(lumen)* execute guarded RegExp text loops on live UTF-16 inputs ([#82](https://github.com/lucid-softworks/lumen/pull/82))
- *(lumen)* trace numeric array fills from nested loop entry on Linux x64 ([#80](https://github.com/lucid-softworks/lumen/pull/80))
- *(lumen)* compile guarded nested array loops on Linux x64 ([#78](https://github.com/lucid-softworks/lumen/pull/78))
- *(lumen)* optimize persistent record graphs on Linux x64 ([#77](https://github.com/lucid-softworks/lumen/pull/77))
- *(lumen)* cache match spans in guarded RegExp loops ([#76](https://github.com/lucid-softworks/lumen/pull/76))
- *(lumen)* interleave guarded numeric loops on x64 ([#75](https://github.com/lucid-softworks/lumen/pull/75))
- *(lumen)* trace private object graph loops on Linux x64 ([#74](https://github.com/lucid-softworks/lumen/pull/74))
- *(lumen)* trace numeric loops through object calls on Linux x64 ([#72](https://github.com/lucid-softworks/lumen/pull/72))

## [0.1.6](https://github.com/lucid-softworks/lumen/compare/v0.1.5...v0.1.6) - 2026-12-13

### Added

- *(node)* fill os, fs and path compatibility gaps ([#67](https://github.com/lucid-softworks/lumen/pull/67))

### Other

- *(lumen)* compile temporary object graphs on Linux x64 ([#71](https://github.com/lucid-softworks/lumen/pull/71))
- *(lumen)* compile recursive calls and private records into guarded x64 regions ([#70](https://github.com/lucid-softworks/lumen/pull/70))
- *(lumen)* defer repeated literal subtrees and speed up x64 field access ([#69](https://github.com/lucid-softworks/lumen/pull/69))
- *(lumen)* speed up RegExp matching, splitting and guarded loops ([#68](https://github.com/lucid-softworks/lumen/pull/68))
- *(lumen)* optimize constructor initialization, x64 conditions and RegExp replacements ([#64](https://github.com/lucid-softworks/lumen/pull/64))
- *(lumen)* speed up RegExp searches, x64 field operations and ASCII reads ([#63](https://github.com/lucid-softworks/lumen/pull/63))
- *(lumen)* optimize x64 loops, property access and calls ([#62](https://github.com/lucid-softworks/lumen/pull/62))
- *(cli)* optimize Vite builds and enable Linux x86-64 runtime defaults ([#60](https://github.com/lucid-softworks/lumen/pull/60))

## [0.1.5](https://github.com/lucid-softworks/lumen/compare/v0.1.4...v0.1.5) - 2026-12-12

### Fixed

- *(lumen)* suspend while closing for-await iterators ([#51](https://github.com/lucid-softworks/lumen/pull/51))
- tail-call side effects, non-extensible array push, and nested async arrows ([#50](https://github.com/lucid-softworks/lumen/pull/50))
- *(bytecode)* preserve arguments captured by arrow functions ([#49](https://github.com/lucid-softworks/lumen/pull/49))

### Other

- *(jit)* optimize x64 array loops, numeric inlining and object allocation ([#57](https://github.com/lucid-softworks/lumen/pull/57))
- *(jit)* accelerate x64 calls, loops, property access and regex execution ([#56](https://github.com/lucid-softworks/lumen/pull/56))
- speed up Vite builds and add a profiled Linux CLI build ([#55](https://github.com/lucid-softworks/lumen/pull/55))
- reduce Vite startup overhead and add x64 JIT fast paths ([#54](https://github.com/lucid-softworks/lumen/pull/54))

## [0.1.4](https://github.com/lucid-softworks/lumen/compare/v0.1.3...v0.1.4) - 2026-11-18

### Added

- *(lumen)* add default-on temporal feature

### Other

- *(jit)* inline numeric branch conditions
- *(jit)* reuse cycle collector scratch buffers
- *(lumen)* streamline exact name cache paths
- *(jit)* scalar-replace dense call spreads
- *(jit)* fast-path numeric modulo operations
- *(lumen)* avoid fixed-width element write allocations
- *(jit)* fast-path string operands in binary add
- *(jit)* reuse numeric CFG array index conversions
- *(jit)* skip impossible scheduler planner starts
- *(lumen)* accelerate typed array numeric reads
- *(lumen)* cache empty base-class construction
- *(jit)* borrow local property receivers
- *(jit)* skip non-loop region planning
- *(lumen)* optimize repeated closure calls
- *(lumen)* expand optimizing JIT coverage and runtime fast paths ([#20](https://github.com/lucid-softworks/lumen/pull/20))
- *(lumen)* improve JIT and runtime performance ([#19](https://github.com/lucid-softworks/lumen/pull/19))

### Added

- *(lumen)* gate the Temporal API behind a default-on `temporal` Cargo feature

## [0.1.3](https://github.com/lucid-softworks/lumen/compare/v0.1.2...v0.1.3) - 2026-07-27

### Added

- *(lumen)* add cross-platform JIT backends
- *(bun)* back jsc diagnostics with lumen heap
- *(bun)* implement bun:ffi via a libffi-free trampoline
- default to JIT tier and add a CLI help menu ([#17](https://github.com/lucid-softworks/lumen/pull/17))
- *(lumen)* inline DestructureGuard and cached-absence prop reads
- *(lumen)* depth-1 name ICs through fresh activations
- *(lumen)* home captured once-per-call block lexicals in the activation
- *(lumen)* compile delete, spread calls, and destructuring for-of heads
- *(lumen)* computed string-key reads through the property ICs
- *(lumen)* dedicated GetProp helper; document the direct-call arity cap
- *(lumen)* dedicated MakeObject/SetProp helpers + under-application direct calls
- *(lumen)* absent-property ICs + Tdz/string-Const templates
- *(lumen)* thread-local size-class caching allocator
- *(lumen)* func-keyed IC retry for fresh closure identities
- *(lumen)* call ICs for needs-env callees + Rc<str> scope keys
- *(lumen)* pre-shaped map templates for closures and object literals
- *(lumen)* native call ICs, charCodeAt intrinsic, string-method ICs
- *(lumen)* x23-x28 join the loop-chain pin pool (NavierStokes +6%)
- *(lumen)* zero-copy aliases + leaner guards in loop chains (NavierStokes +13%)
- *(lumen)* free names in loop chains + receiver pins (NavierStokes +45%)
- *(lumen)* direct shared-ctx JIT→JIT calls on by default
- *(lumen)* LUMEN_GC_DUMP=1 prints external-rooted objects and scopes
- *(lumen)* probe all 4 call-IC ways inline + direct-call teardown stub
- *(lumen)* widen property ICs to 4 ways
- *(lumen)* direct shared-ctx JIT→JIT calls (opt-in: LUMEN_JIT_DIRECT=1)
- *(cli)* nightly builds stamp --version with the commit hash
- *(lumen)* direct-call scaffolding — handler_floor, CallIc.direct gates, jit_direct_finish
- *(cli)* lumen --version / -v on both binaries
- *(lumen)* inline way-1 call-IC probe in the JIT call template (arc 3a)
- *(lumen)* InterpLayout — runtime-probed Interp field offsets for the asm call thunk
- *(lumen-runtime)* reportError + global onerror/onunhandledrejection — WinterTC 56/56
- *(lumen)* JSON modules — JSON.parse semantics for attribute-less .json imports, tests
- *(lumen)* import-bytes modules — Uint8Array over an immutable buffer, plus the missing indexed-write guard
- *(lumen)* import-text modules end to end — attribute-aware host loader
- *(lumen)* put Intl/ECMA-402 behind a default-on 'intl' cargo feature — 32% smaller binaries without it

### Fixed

- *(tests)* scope scheduler planner checks to arm64
- *(lumen)* update x64 new opcode match
- *(lumen)* revalidate direct calls after GC polls
- *(node)* detect proxy and key object types
- *(lumen)* keep transient computed keys out of the pointer-keyed stub cache
- *(lumen)* resolve helper-op envs through the swapped env_raw
- *(lumen)* gate pointer-layout asserts to the JIT platform — wasm32 CI break
- *(lumen)* cfg-gate loop-chain planner types for non-aarch64 targets
- *(lumen)* NameIc global-mode packing is u64, not usize — unbreaks the wasm32 build

### Other

- format Rust workspace
- speed up JIT constructor dispatch
- *(lumen)* expand guarded JIT regions and packed fast paths
- *(lumen)* inline hot x64 JIT operations
- *(lumen)* poll direct calls by allocation pressure
- *(lumen)* widen direct-call gc polling window
- *(lumen)* compact warmed property probes
- *(lumen)* amortize jit call gc polling
- *(lumen)* inline bounded polymorphic call chains
- *(lumen)* recycle object registry slots
- *(lumen)* move activation calls into fixed jit frames
- *(lumen)* inline packed numeric element writes
- *(lumen)* inline packed dense element reads
- *(lumen)* inline constructor field creation
- *(lumen)* inline ordinary instanceof checks
- *(lumen)* resume direct calls after GC polls
- *(lumen)* compile regular expression literals
- *(lumen)* compile free-name compound assignments
- *(lumen)* embed constructor creation guards
- *(lumen)* right-size constructor field storage
- *(lumen)* fast-path dense apply arguments
- *(lumen)* protect default instanceof dispatch
- *(lumen)* cache well-known symbol property keys
- *(lumen)* inline hot property lookup primitives
- *(lumen)* streamline ordinary instanceof checks
- *(lumen)* pack resident property values
- *(lumen)* right-size small property maps
- *(lumen)* shrink object allocations to 128 bytes
- *(lumen)* compact sparse runtime vectors
- *(lumen)* compact runtime values
- *(lumen)* pack property descriptor flags
- *(lumen)* release dead object storage sooner
- *(lumen)* pack small dense numeric arrays
- *(lumen)* compact property map metadata
- *(lumen)* reduce dense array memory
- *(lumen)* speed up v8 hot paths and bound memory
- *(lumen)* capture-scan bail log names the function
- *(lumen)* LUMEN_JIT_LOOPLOG reports vec pins and names
- *(lumen)* FnFrame repr(C) + offset asserts (arc 3b prep)
- *(lumen)* assert JitCtx.interp at asm-visible offset 72 (arc 3b prep)
- *(lumen)* split call_jit_cached into probe + call_jit_committed
- *(lumen)* inline the shared-reference decrement in run_moved's slot drops
- *(lumen)* identity-cached JIT construct — construct_jit_fast
- *(lumen)* set-side stub cache + raw-pointer realm-root walk
- *(lumen)* key-checked JIT property arm + two-way set template
- *(lumen)* call-path trims — boxed pending_tail, refcount-free env borrow
- *(lumen)* array shape stability + key-checked ICs + dense push/pop + stub cache
- *(lumen)* halve Property — box the accessor pair (80B → 40B)
- *(lumen)* receiver-direct property writes — SetPropThisDrop/SetPropLocalDrop
- *(lumen)* receiver-direct property reads (GetPropThis / GetPropLocal)
- *(lumen)* two-way property ICs + polymorphic and nested splicing
- *(lumen)* inline template for Op::Undef
- *(lumen)* splice free-name, index, and plain call sites too
- *(lumen)* mirror-slim element stores in per-op chains
- *(lumen)* mirror element reads in the standalone element templates
- *(lumen)* raw-f64 dense element mirror + guard-free int element loads
- *(lumen)* speculative inlining of hot monomorphic callees
- *(lumen)* loop-spanning JIT register chains with integer lowering
- *(lumen)* inline store/eq/call/creation ICs in the JIT — v8-v7 composite 1,023 -> 1,222, Richards 670 -> 1,150, DeltaBlue 472 -> 659
- *(lumen)* compile optional chains, for-of, body-level destructuring, templates — ejs 15 s -> 8.7 s; fixes a compiled-tier handler leak
- *(lumen)* capacity-carrying strings (LStr) + in-place append — yt-dlp/ejs 82 s -> 15 s (223x total vs issue #12)
- *(lumen)* kill two O(n^2) string pathologies — yt-dlp/ejs 55.8 min -> 82 s
- *(lumen)* chain-level receiver caching — NavierStokes ~14k, composite holds past 1,000
- *(lumen)* Crypto 531 -> ~3,300, composite past 1,000 — chain hygiene, dense pad, global name IC, JIT-to-JIT fast call
- *(lumen)* 10x NavierStokes (1,041 -> 11,222) — register chains, name IC, element templates, loop tier-up

## [0.1.2](https://github.com/lucid-softworks/lumen/compare/v0.1.1...v0.1.2) - 2026-07-08

### Added

- *(lumen)* ARM64 template JIT tier (--tier=jit) for macOS/Apple Silicon
- *(lumen)* ESM↔CJS interop, file:// import.meta, async-safe import()
- *(lumen-node)* expand N-API to rollup's full surface
- *(lumen-node)* load N-API native addons (.node)
- *(lumen)* data-carrying native callable (Callable::NativeData)
- *(lumen-node)* node:child_process (real subprocesses)
- *(lumen-runtime)* report unhandled promise rejections
- *(lumen)* embed helpers for the i64/number value bridge
- *(lumen)* capture call-stack frames for Error.stack
- *(lumen)* AST snapshot codec for precompiled glue
- *(lumen)* typed-array byte bridge on the embed surface
- *(lumen)* eval_value + precise incomplete-input detection for the REPL
- *(lumen)* curated embedder surface behind an `embed` feature
- *(lumen)* interactive REPL — persistent realm, real multi-line continuation
- *(lumen)* bytecode execution tier v0 — opt-in, oracle-checked, 247 on v8-v7
- *(lumen)* wasm playground — engine compiled to WebAssembly + GitHub Pages site

### Fixed

- *(lumen)* correct the JIT inline-cache object-graph offsets (they were disabling the IC)
- *(lumen)* gate JIT Value-layout asserts to aarch64-macos (wasm build)
- *(lumen)* hoist var declarations out of switch cases
- *(lumen)* resolve CLDR unit patterns by category-prefixed id
- *(lumen)* run every/some hole check through proxy [[HasProperty]]
- *(lumen)* round Number.prototype.toFixed half-up on exact ties
- *(lumen)* thread label into while/do-while loops so labelled continue works
- *(lumen)* keep coroutine return values when tail-call state leaks in
- *(lumen)* [Symbol.asyncDispose] calls return() with no arguments

### Other

- *(lumen)* walk the scope chain by raw pointer in get_var_with (no per-hop Rc clone)
- *(lumen)* extract run_compiled_chunk / bind_compiled_this from the lean call path
- *(lumen)* inline property caches in JIT machine code (GetProp / GetMethod)
- *(lumen)* object shapes (hidden classes) for O(1) inline-cache validation
- *(lumen)* walk the property IC prototype chain by raw pointer, no per-hop Gc clones
- *(lumen)* index-free small property maps, interned function keys, FxHash GC scope index
- *(lumen)* regex scan prescan + byte-mode subjects, deferred RegExp statics, O(n) array truncation
- *(lumen)* closures, constructs, proto-ICs, and lean calls in the bytecode VM
- *(lumen)* std-only benchmark harness + engine and internals suites
- *(lumen)* split builtins/mod.rs into per-object modules
- *(lumen)* drop dead non-trap-aware has_property
- *(lumen)* compile labelled break/continue on the bytecode VM
- *(lumen)* compile try/catch in the bytecode VM (incl. across await)
- *(lumen)* run async functions on the bytecode VM (no OS-thread coroutine)
- *(lumen)* inline caches for bytecode property get/set
- *(lumen)* pool coroutine worker threads instead of one-per-call
- *(lumen-bytecode)* in-place ++/-- op and discard-mode stores
- *(lumen)* dense array elements + in-place local updates — 186 on v8-v7 (from 167)
- *(lumen)* +44% on the classic V8 suite — string fast paths, cached hoisting, leaner hot loops

## [0.1.1](https://github.com/lucid-softworks/lumen/compare/v0.1.0...v0.1.1) - 2026-07-05

### Other

- update Cargo.lock dependencies
