// Both endpoints use one line per frame on Lumen's private stdio channel.
// Base64 guards the line boundary even for binary data and embedded newlines.
const IPC_PREFIX = "\x1eLUMEN_IPC ";
function encodeForkFrame(message, advanced) {
  const payload = advanced
    ? Buffer.from(globalThis.__serializeForClone(message)).toString("base64")
    : JSON.stringify(message === undefined ? null : message);
  return IPC_PREFIX + payload + "\n";
}
function decodeForkFrame(line, advanced) {
  const payload = line.slice(IPC_PREFIX.length);
  return advanced
    ? globalThis.__deserializeClone(Buffer.from(payload, "base64"))
    : JSON.parse(payload);
}
