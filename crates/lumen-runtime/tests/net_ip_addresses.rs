use lumen_runtime::{Completion, Runtime};

fn run(source: &str) {
    match Runtime::new().eval(source).expect("source parses") {
        Completion::Value(_) => {}
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
}

#[test]
fn is_ip_accepts_only_valid_addresses() {
    run(r#"
      const assert = require("node:assert");
      const net = require("node:net");
      const cases = {
        4: ["0.0.0.0", "1.2.3.4", "255.255.255.255"],
        6: [
          "::", "::1", "1::", "1:2:3:4:5:6:7:8", "1:2:3:4:5:6:7::", "::2:3:4:5:6:7:8",
          "::ffff:1.2.3.4", "64:ff9b::1.2.3.4", "1:2:3:4:5:6:1.2.3.4", "fe80::1%eth0", "::ffff:1.2.3.4%1",
        ],
        0: [
          "", "1.2.3", "1.2.3.04", "256.1.1.1", "1.2.3.4\n", "1.2.3.4%eth0", ":", ":::", "1:2:3:4:5:6:7",
          ":1:2:3:4:5:6:7", "1:2:3:4:5:6:7:8:9", "1:2:3:4:5:6:7:8::", "1::2::3", "12345::", "g::",
          "::1.2.3", "::ffff:1.2.3.04", "1.2.3.4::", "1:2:3:4:5:6:7:1.2.3.4", "fe80::1%", "fe80::1%a_b",
          undefined, null, 1,
        ],
      };
      for (const [version, addresses] of Object.entries(cases)) {
        for (const address of addresses) {
          assert.strictEqual(net.isIP(address), Number(version), String(address));
          assert.strictEqual(net.isIPv4(address), version === "4", String(address));
          assert.strictEqual(net.isIPv6(address), version === "6", String(address));
        }
      }
    "#);
}

#[test]
fn block_list_matches_ipv4_mapped_addresses() {
    run(r#"
      const assert = require("node:assert");
      const { BlockList } = require("node:net");
      const rules = {
        address: (list) => list.addAddress("10.0.0.1"),
        range: (list) => list.addRange("10.0.0.1", "10.0.0.9"),
        subnet: (list) => list.addSubnet("10.0.0.0", 8),
        "mapped address": (list) => list.addAddress("::ffff:10.0.0.1", "ipv6"),
        "mapped range": (list) => list.addRange("::ffff:10.0.0.0", "::ffff:10.0.0.9", "ipv6"),
        "mapped subnet": (list) => list.addSubnet("::ffff:10.0.0.0", 104, "ipv6"),
      };
      for (const [name, add] of Object.entries(rules)) {
        const list = new BlockList();
        add(list);
        assert.strictEqual(list.check("10.0.0.1"), true, name);
        assert.strictEqual(list.check("::ffff:10.0.0.1", "ipv6"), true, name);
        assert.strictEqual(list.check("::ffff:a00:1", "ipv6"), true, name);
        assert.strictEqual(list.check("11.0.0.1"), false, name);
        assert.strictEqual(list.check("::ffff:11.0.0.1", "ipv6"), false, name);
        assert.strictEqual(list.check("::10.0.0.1", "ipv6"), false, name);
        assert.strictEqual(list.check("10.0.0.01"), false, name);
      }
      const all = new BlockList();
      all.addSubnet("0.0.0.0", 0);
      assert.strictEqual(all.check("::ffff:1.2.3.4", "ipv6"), true);
      assert.strictEqual(all.check("::1", "ipv6"), false);
    "#);
}
