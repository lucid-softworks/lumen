// Include only in programs run with lumen-cli --deno.
declare namespace Deno {
  const args: string[];
  const version: { deno: "2.5.6"; lumen: string };
  const build: {
    target: string;
    arch: string;
    os: string;
    vendor: string;
    env: string;
    standalone: false;
  };
}

declare namespace Deno {
  namespace errors {
    class NotCapable extends Error {}
    class NotFound extends Error {}
    class PermissionDenied extends Error {}
    class IsADirectory extends Error {}
  }
  const env: { get(key: string): string | undefined };
  function readTextFile(path: string | URL): Promise<string>;
  function readTextFileSync(path: string | URL): string;
}
