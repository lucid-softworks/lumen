use std::{fs, process::Command};

#[test]
fn pipeline_destination() {
    let root =
        std::env::temp_dir().join(format!("lumen-pipeline_destination-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.mjs"),
        r#"
    import {Readable, pipeline, promises} from "node:stream";
    for (const chunks of [[], ["a"]]) {
      const source = Readable.from(chunks);
      let caught;
      try { pipeline(source, Readable.from([]), () => console.log("unexpected callback")); }
      catch (error) { caught = error; }
      if (!(caught instanceof TypeError) || caught.code !== "ERR_INVALID_ARG_TYPE" ||
          source.listenerCount("data")) throw Error("invalid destination");
      const error = await promises.pipeline(Readable.from(chunks), Readable.from([])).catch(e => e);
      if (error?.code !== "ERR_INVALID_ARG_TYPE") throw Error("expected rejection");
    }
    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.mjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        output.stdout.is_empty() && output.stderr.is_empty(),
        "{output:?}"
    );
}
