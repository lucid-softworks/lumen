use lumen_runtime::Runtime;

fn run(source: &str, key: &str) {
    Runtime::new()
        .eval_module(source, key)
        .unwrap_or_else(|error| panic!("{key}: {error}"));
}

#[test]
fn module_constructors_accept_an_existing_instance() {
    run(
        include_str!("fixtures/module_call_without_new.mjs"),
        "module_call_without_new.mjs",
    );
}

#[test]
fn module_instances_made_the_old_way_move_data() {
    run(
        include_str!("fixtures/module_call_without_new_io.mjs"),
        "module_call_without_new_io.mjs",
    );
}

#[test]
fn tls_server_made_the_old_way_serves_a_client() {
    run(
        include_str!("fixtures/tls_call_without_new.mjs"),
        "tls_call_without_new.mjs",
    );
}

// Node accepts custom ticket keys. Lumen's listener refuses them, also on a legacy server.
#[test]
fn tls_server_made_the_old_way_still_refuses_custom_ticket_keys() {
    run(
        r#"
        import assert from "node:assert/strict";
        import tls from "node:tls";
        import { inherits } from "node:util";

        function LegacyServer(options) { tls.Server.call(this, options); }
        inherits(LegacyServer, tls.Server);
        const server = new LegacyServer({ ticketKeys: Buffer.alloc(48, 1) });
        assert.throws(() => server.listen(0), /Custom TLS ticket keys/);
        "#,
        "tls_ticket_keys.mjs",
    );
}
