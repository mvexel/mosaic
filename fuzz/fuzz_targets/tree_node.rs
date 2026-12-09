//! The payload of a tree node, as each kind of tree reads it.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    mosaic_fuzz::tree::fuzz_node(data);
});
