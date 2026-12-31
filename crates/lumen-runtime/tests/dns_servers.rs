use lumen_runtime::Runtime;
use std::{net::UdpSocket, thread, time::Duration};

#[test]
fn resolver_queries_its_own_udp_endpoint() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let addr = socket.local_addr().unwrap();
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let mut packet = [0; 512];
            let (n, peer) = socket.recv_from(&mut packet).unwrap();
            let mut reply = packet[..n].to_vec();
            reply[2..4].copy_from_slice(&[0x81, 0x80]);
            reply[6..8].copy_from_slice(&[0, 1]);
            reply.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 1, 0, 4, 192, 0, 2, 7]);
            socket.send_to(&reply, peer).unwrap();
        }
    });
    Runtime::new()
        .eval_module(
            &r#"
        import dns from "node:dns";
        const before = dns.getServers().join();
        const r = new dns.promises.Resolver({timeout:1000, tries:1});
        r.setServers(["SERVER"]);
        const result = r.resolve4("test.invalid");
        r.setServers([]);
        if ((await result)[0] !== "192.0.2.7") throw Error("wrong resolver");
        const cb = new dns.Resolver();
        cb.setServers(["SERVER"]);
        await new Promise((resolve,reject) => cb.resolve("test.invalid","A",(err,ips) =>
            err || ips[0] !== "192.0.2.7" ? reject(err || Error("callback")) : resolve()));
        if (dns.getServers().join() !== before) throw Error("global resolver changed");
    "#
            .replace("SERVER", &addr.to_string()),
            "dns_servers.mjs",
        )
        .unwrap();
    server.join().unwrap();
}
