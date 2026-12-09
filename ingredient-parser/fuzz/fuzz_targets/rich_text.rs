#![no_main]
//! `RichParser::parse` returns a Result; on any input it must not panic,
//! every parsed measure must format without panicking, and non-scalable
//! measures (length, time, temperature, money, calories) must stay unchanged
//! under scaling.
use ingredient::rich_text::{Chunk, RichParser};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &str| {
    let parser = RichParser::new(["flour", "sugar", "salt", "milk", "oil", "water"]);
    if let Ok(chunks) = parser.parse(data) {
        for chunk in chunks {
            if let Chunk::Measure(measures) = chunk {
                for m in measures {
                    let _ = format!("{m}");
                    let scaled = m.scale(2.0);
                    let _ = format!("{scaled}");
                    if !m.kind().is_scalable() {
                        assert_eq!(scaled, m);
                    }
                }
            }
        }
    }
});
