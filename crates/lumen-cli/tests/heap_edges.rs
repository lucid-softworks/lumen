use std::process::Command;

#[test]
fn heap_edges() {
    let path = std::env::temp_dir().join(format!("heap_edges-{}.cjs", std::process::id()));
    std::fs::write(&path, r#"
const value = {};
globalThis.kept = { map:new Map([[1,value]]), set:new Set([value]), array:[value] };
value.cycle = kept;
Object.defineProperty(value, "trap", { get(){throw Error("invoked getter")} });
const {snapshot,nodes,edges,strings}=JSON.parse(Bun.generateHeapSnapshot("v8"));
if (nodes.length !== snapshot.node_count*7 || edges.length !== snapshot.edge_count*3) throw Error("counts");
const links = {};
let pos=0;
for(let i=0;i<nodes.length;i+=7){
  const out=links[i]=Object.create(null);
  for(let j=0;j<nodes[i+4];j++,pos+=3)
    out[edges[pos]===1?edges[pos+1]:strings[edges[pos+1]]]=edges[pos+2];
}
const holder=links[links[0].globalThis].kept;
const root=links[holder];
const item=links[root.array][0];
if (links[item].cycle!==holder || links[root.map]["value 0"]!==item ||
    links[root.set]["value 0"]!==item || pos!==edges.length) throw Error("paths");
console.log("ok");
"#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .arg(&path)
        .output()
        .unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "ok");
}
