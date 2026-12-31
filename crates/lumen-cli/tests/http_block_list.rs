use std::{fs, process::Command};

#[test]
fn http_block_list() {
    let root = std::env::temp_dir().join(format!("lumen-http_block_list-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("main.cjs"), r#"
const http=require('http')
const server=http.createServer((req,res)=>{console.log('request',req.headers.host.split(':')[0]);res.end('ok')})
server.listen(0,'127.0.0.1',()=>{
 const httpPort=server.address().port
 const blockList=new (require('net').BlockList)()
 blockList.addAddress('127.0.0.1')
 const r=http.get({host:'test.invalid',port:httpPort,blockList,lookup(name,options,cb){
   console.log('lookup called')
   if(options.all)cb(null,[{address:'127.0.0.1',family:4}])
   else cb(null,'127.0.0.1',4)
 }},res=>{console.log('status',res.statusCode);res.resume();server.close()})
 r.on('error',err=>{console.log('error',err.code)
   http.get({host:'test.invalid',port:httpPort,lookup(name,opts,cb){cb(null,'127.0.0.1',4)}},res=>{
     console.log('allowed',res.statusCode);res.resume();server.close()
   })})
})
    "#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "lookup called",
            "error ERR_IP_BLOCKED",
            "request test.invalid",
            "allowed 200"
        ]
    );
}
