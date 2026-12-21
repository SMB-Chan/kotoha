// Build from the public sources only. Never package desktop learning or personal dictionaries.
use kotoha_android::predict::Predictor;
use linuxime_core::{ConnectionMatrix, Dictionary};
use std::path::Path;
fn main() -> std::io::Result<()> {
    let src = Path::new("data/external/mozc");
    for n in 0..10 {
        std::fs::metadata(src.join(format!("dictionary{n:02}.txt")))?;
    }
    let out = std::env::args_os().nth(1).expect("assets directory");
    let out = Path::new(&out);
    let dict = Dictionary::load_mozc_dir(src, Some(80))?;
    dict.save_bin(out.join("dict.bin"))?;
    Predictor::build(&dict).save(&out.join("predict.bin"))?;
    ConnectionMatrix::load_mozc(src.join("connection_single_column.txt"))?
        .save_bin(out.join("conn.bin"))
}
