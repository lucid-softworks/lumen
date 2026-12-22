use lumen_runtime::Runtime;

#[test]
fn multipart_names() {
    Runtime::new()
        .eval_module(
            r#"
            for (const field of ['"image"', 'image']) {
              const body = '--part\r\nContent-Disposition: form-data; filename="a;name=bad.png"; NAME = ' +
                field + '\r\nContent-Type: image/png\r\n\r\nabc\r\n--part--\r\n';
              const req = new Request("http://localhost/", { method:"POST", body,
                headers:{"Content-Type":'multipart/form-data; boundary="part"'} });
              const file = (await req.formData()).get("image");
              if (file?.name !== "a;name=bad.png" || file.size !== 3 || await file.text() !== "abc")
                throw Error("multipart parameter");
            }
            "#,
            "multipart_names.mjs",
        )
        .unwrap();
}
