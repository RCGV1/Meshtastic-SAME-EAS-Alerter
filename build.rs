use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, write::GzEncoder};
use ring::digest::{SHA256, digest};
use std::{env, fs, io::Write, path::PathBuf};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for name in ["dashboard", "pair"] {
        let path = format!("src/{name}.html");
        println!("cargo:rerun-if-changed={path}");
        let html = fs::read_to_string(path).unwrap();
        let script = html
            .split_once("<script>")
            .unwrap()
            .1
            .split_once("</script>")
            .unwrap()
            .0;
        let hash = STANDARD.encode(digest(&SHA256, script.as_bytes()));
        fs::write(out.join(format!("{name}.hash")), hash).unwrap();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(html.as_bytes()).unwrap();
        fs::write(out.join(format!("{name}.gz")), encoder.finish().unwrap()).unwrap();
    }
}
