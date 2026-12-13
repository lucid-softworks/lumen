// A split-pane editor keeps a short undo history. Compare editing one
// pane with exporting all panes, using both empty and populated layouts.
// Run directly in a JS shell. Times are independent of the V8 suite.
function blank(depth, title) {
  if (!depth) return { title: title + ".txt", cursor: [0, 0], id: 0 };
  return { first: blank(depth - 1, title), second: blank(depth - 1, title) };
}

function populated(depth, title, id) {
  if (!depth) return { title: title + ".txt", cursor: [0, 0], id: id };
  return {
    first: populated(depth - 1, title, id * 2),
    second: populated(depth - 1, title, id * 2 + 1),
  };
}

function pane(tree, index) {
  while (tree.first) {
    tree = index & 1 ? tree.second : tree.first;
    index >>>= 1;
  }
  return tree;
}

function inspectPane(p) {
  return p.id + p.title.length + p.title.charCodeAt(0) +
    p.cursor[0] * 101 + p.cursor[1];
}

function inspectAll(tree) {
  if (!tree.first) return inspectPane(tree);
  return inspectAll(tree.first) + inspectAll(tree.second);
}

function edit(create, exportAll, rounds) {
  const history = [];
  let checksum = 0;
  for (let i = 0; i < rounds; i++) {
    const tree = create(5, String(i), i);
    const index = (i * 13) & 31;
    const current = pane(tree, index);
    current.cursor[0] = i % 200;
    current.cursor[1] = i % 80;
    if (pane(tree, index) !== current || pane(tree, index ^ 16).cursor[0] !== 0) {
      throw Error("Lost pane identity or shared cursor");
    }
    history[i % 64] = tree;
    checksum += exportAll ? inspectAll(tree) : inspectPane(current);
  }
  for (const tree of history) checksum += inspectAll(tree);
  return checksum;
}

function measure(name, create, exportAll, expected) {
  edit(create, exportAll, 512);
  const start = Date.now();
  const result = edit(create, exportAll, 20000);
  const elapsed = Date.now() - start;
  console.log(name, elapsed, result);
  if (result !== expected) throw Error(name + " produced " + result);
}

measure("blank-edit", blank, false, 204173429);
measure("blank-export", blank, true, 241028864);
measure("populated-edit", populated, false, 7912785253);
measure("populated-export", populated, true, 206349330688);
