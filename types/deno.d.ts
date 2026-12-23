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
