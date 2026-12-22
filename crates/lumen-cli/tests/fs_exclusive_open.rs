use std::{fs, process::Command};

#[test]
fn fs_exclusive_open() {
    let root = std::env::temp_dir().join(format!("lumen-fs_exclusive_open-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.cjs"),
        r#"
const fs = require('node:fs')
const file = fs.mkdtempSync('exclusive-') + '/existing'
fs.writeFileSync(file,'original')
const flags = fs.constants.O_CREAT | fs.constants.O_EXCL
try {
  const fd = fs.openSync(file,flags)
  console.log('sync opened')
  fs.closeSync(fd)
} catch(e) { console.log('sync',e.code) }
fs.open(file,flags,(err,fd)=>{
  console.log('callback',err?.code ?? 'opened')
  if(!err) fs.closeSync(fd)
})
fs.promises.open(file,flags).then(f=>{
  console.log('promise opened')
  return f.close()
},err=>console.log('promise',err.code))
for (const flag of ["wx", "ax+", flags | fs.constants.O_WRONLY]) {
  try { fs.openSync(file, flag); throw Error("opened existing file"); }
  catch (e) { if (e.code !== "EEXIST") throw e; }
}
fs.closeSync(fs.openSync(file + ".new", "wx"))
const fd = fs.openSync(file + ".readonly", flags)
try { fs.writeSync(fd, "bad"); throw Error("unexpected write"); }
catch (e) { if (e.code !== "EBADF") throw e; }
fs.closeSync(fd)

    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.cjs")
        .output()
        .unwrap();
    let dir = fs::read_dir(&root)
        .unwrap()
        .flatten()
        .find(|e| e.path().is_dir())
        .unwrap();
    assert_eq!(fs::read(dir.path().join("existing")).unwrap(), b"original");
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let mut lines = stdout.lines().collect::<Vec<_>>();
    lines.sort();
    assert_eq!(lines, ["callback EEXIST", "promise EEXIST", "sync EEXIST"]);
}
