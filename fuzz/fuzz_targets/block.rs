//! A block: its header, each frame decoder, the relation boxes. What
//! decodes is read row by row, copied to another batch and encoded again,
//! as an update does with the blocks it changes.
#![no_main]

use libfuzzer_sys::fuzz_target;
use mosaic_fuzz::batch::{Batch, Intern};
use mosaic_fuzz::block::*;
use std::cell::RefCell;

thread_local! {
    static DEC: RefCell<Decoder> = RefCell::new({
        let mut d = Decoder::new().unwrap();
        d.skip_sums = true;
        d
    });
    static ENC: RefCell<Encoder> = RefCell::new(Encoder::new(1).unwrap());
}

fuzz_target!(|data: &[u8]| {
    let _ = block_address(data);
    let _ = header_len(data);
    DEC.with(|d| {
        let mut d = d.borrow_mut();
        let mut boxes = Vec::new();
        let _ = d.rel_boxes(data, &mut boxes);
        for mask in [M_ALL, M_NT | M_NU | M_TAGS, M_W | M_GEOM, M_W, M_W | M_REFS, M_R | M_GEOM | M_TAGS] {
            let mut b = Batch::new();
            if d.decode(data, mask, &mut b).is_err() {
                continue;
            }
            mosaic_fuzz::touch(&b);
            if mask != M_ALL {
                continue;
            }
            // Copied and encoded again, as an update does.
            let mut c = Batch::new();
            let mut map = Intern::default();
            for r in 0..b.n_id.len() as u32 {
                c.copy_node(&b, r, &mut map);
            }
            for r in 0..b.w_id.len() as u32 {
                c.copy_way(&b, r, &mut map);
            }
            for r in 0..b.r_id.len() as u32 {
                c.copy_rel(&b, r, &mut map);
            }
            mosaic_fuzz::touch(&c);
            let rows = |n: usize| (0..n as u32).collect::<Vec<u32>>();
            let mut out = Vec::new();
            ENC.with(|e| {
                e.borrow_mut()
                    .encode(&c, &rows(c.n_id.len()), &rows(c.w_id.len()), &rows(c.r_id.len()), &mut out)
                    .unwrap()
            });
            let mut again = Batch::new();
            d.decode(&out, M_ALL, &mut again).expect("a block encoded from decoded rows does not decode");
            assert_eq!(
                (again.n_id.len(), again.w_id.len(), again.r_id.len()),
                (b.n_id.len(), b.w_id.len(), b.r_id.len())
            );
        }
    });
});
