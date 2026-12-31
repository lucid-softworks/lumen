#!/usr/bin/env python3
"""Compare timer latency during blocked Node filesystem calls on Unix.

Run with two lumen-cli binaries built with the same profile, baseline first.
Each pair alternates execution order. The parent supplies the FIFO peer after
150 ms so that even a runtime blocked in a synchronous syscall can finish.
"""

import argparse
import os
from pathlib import Path
import select
from statistics import median
import subprocess
import tempfile
import time


CASES = {
    "promise read": 'await fs.promises.readFile("pipe", "utf8")',
    "callback read": '''await new Promise((resolve, reject) =>
        fs.readFile("pipe", "utf8", (e, value) => e ? reject(e) : resolve(value)))''',
    "handle read": '(await handle.read(Buffer.alloc(1))).buffer.toString()',
    "stream read": '''await new Promise((resolve, reject) => {
        let text = "";
        fs.createReadStream("pipe").on("data", c => { text += c.toString(); })
          .on("error", reject).on("close", () => resolve(text));
    })''',
    "stream write": '''await new Promise((resolve, reject) => {
        fs.createWriteStream("pipe").on("error", reject).on("close", resolve).end("x");
    })''',
    "promise write": 'await fs.promises.writeFile("pipe", "x")',
}


def sample(binary, case):
    with tempfile.TemporaryDirectory() as root:
        fifo = Path(root) / "pipe"
        os.mkfifo(fifo)
        writing = case.endswith(" write")
        handle = case == "handle read"
        source = f'''
            import fs from "node:fs";
            {'const handle = await fs.promises.open("pipe", "r");' if handle else ''}
            const start = Date.now();
            setTimeout(() => console.log(Date.now() - start), 10);
            console.log("ready");
            const result = {CASES[case]};
            {'await handle.close();' if handle else ''}
            {'if (result !== "x") throw Error("wrong read result");' if not writing else ''}
        '''
        Path(root, "sample.mjs").write_text(source)
        peer = None
        with subprocess.Popen([binary, "sample.mjs"], cwd=root,
                              stdout=subprocess.PIPE, text=True) as child:
            try:
                if not writing:
                    peer = os.open(fifo, os.O_RDWR)
                ready, _, _ = select.select([child.stdout], [], [], 15)
                if not ready or child.stdout.readline().strip() != "ready":
                    raise RuntimeError(f"{case} did not start")
                time.sleep(0.15)
                if writing:
                    peer = os.open(fifo, os.O_RDONLY | os.O_NONBLOCK)
                else:
                    os.write(peer, b"x")
                    os.close(peer)
                    peer = None
                output, _ = child.communicate(timeout=10)
                if child.returncode or (writing and os.read(peer, 2) != b"x"):
                    raise RuntimeError(f"{case} failed")
                return int(output.strip())
            finally:
                if peer is not None:
                    os.close(peer)
                if child.poll() is None:
                    child.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--pairs", type=int, default=5)
    args = parser.parse_args()
    binaries = [args.before.resolve(), args.after.resolve()]
    for case in CASES:
        before, after = [], []
        for index in range(args.pairs):
            for side in (index % 2, 1 - index % 2):
                (before, after)[side].append(sample(binaries[side], case))
        wins = sum(a < b for a, b in zip(after, before))
        print(f"{case}: {before} -> {after} ms, medians "
              f"{median(before)} -> {median(after)} ms, "
              f"{wins}/{args.pairs} faster", flush=True)


if __name__ == "__main__":
    main()
