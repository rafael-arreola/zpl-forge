//! High-throughput 1,000-page batch PDF generation with image deduplication.
//!
//! Parses a single `4.0 × 2.5 in` shipping-label template once, binds 1,000
//! zero-copy [`VariableResolver`] records, and renders a single multi-page PDF to
//! `examples/06_batch_multipage_pdf.pdf` via [`ZplEngine::render_pages`].
//!
//! Every page shares the same monochrome `^GF` warehouse icon, which
//! [`PdfNativeBackend`] automatically deduplicates into a single `ImageXObject`
//! across all 1,000 pages.
//!
//! Run with:
//! ```sh
//! cargo run --release --no-default-features --features pdf --example 06_batch_multipage_pdf
//! ```

use std::time::Instant;

use flate2::Compression;
use zpl_forge::forge::pdf_native::PdfNativeBackend;
use zpl_forge::{Resolution, Unit, VariableResolver, ZplEngine};

const LABEL_COUNT: usize = 1_000;

/// Compact 32×32 monochrome warehouse icon (4 bytes/row × 32 rows = 128 bytes ASCII hex).
const WAREHOUSE_ICON_GFA: &str = concat!(
    "0003C000", "000FF000", "003C3C00", "00F00F00", "03C003C0", "0F0000F0", "3C00003C", "F000000F",
    "FFFFFFFF", "80000001", "80000001", "807FFE01", "807FFE01", "80400201", "80400201", "804FF201",
    "804FF201", "80481201", "80481201", "80481201", "804FF201", "804FF201", "80400201", "80481201",
    "80481201", "80481201", "80481201", "80481201", "80481201", "80400201", "807FFE01", "FFFFFFFF",
);

const RECIPIENTS: [&str; 6] = [
    "Elena Morales",
    "David Kim",
    "Sofia Novak",
    "Marcus Chen",
    "Hannah Abbott",
    "Mateo Rivera",
];

const CITIES: [&str; 6] = [
    "Austin, TX 78701",
    "Seattle, WA 98101",
    "Chicago, IL 60601",
    "Denver, CO 80202",
    "Miami, FL 33130",
    "Boston, MA 02108",
];

struct LabelVars {
    seq: String,
    order_id: String,
    tracking: String,
    recipient: &'static str,
    city: &'static str,
    weight: String,
    bin: String,
}

impl VariableResolver for LabelVars {
    fn get(&self, key: &str) -> Option<&str> {
        match key {
            "SEQ" => Some(&self.seq),
            "ORDER_ID" => Some(&self.order_id),
            "TRACKING" => Some(&self.tracking),
            "RECIPIENT" => Some(self.recipient),
            "CITY" => Some(self.city),
            "WEIGHT" => Some(&self.weight),
            "BIN" => Some(&self.bin),
            _ => None,
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let zpl = format!(
        "^XA\
         ^CI28\
         ^FO18,18^GB776,471,3^FS\
         ^FO18,18^GB776,58,58^FS\
         ^FR^FO36,34^A0N,28,28^FDZPL-FORGE BATCH DISPATCH^FS\
         ^FR^FO580,36^A0N,24,24^FB194,1,0,R,0^FDLABEL {{{{SEQ}}}}/1000^FS\
         ^FO36,92^GFA,128,128,4,{icon}^FS\
         ^FO86,92^A0N,24,24^FDORDER: {{{{ORDER_ID}}}}   BIN: {{{{BIN}}}}^FS\
         ^FO86,120^A0N,20,20^FDWT: {{{{WEIGHT}}}} kg   PRIORITY GROUND^FS\
         ^FO36,154^GB740,2,2^FS\
         ^FO36,170^A0N,18,18^FDSHIP TO:^FS\
         ^FO36,194^A0N,32,32^FD{{{{RECIPIENT}}}}^FS\
         ^FO36,232^A0N,26,26^FD{{{{CITY}}}}^FS\
         ^FO36,292^BY3,2,126^BCN,126,Y,N,N^FD{{{{TRACKING}}}}^FS\
         ^FO636,174^BQN,2,4^FDQA,https://zpl-forge.dev/t/{{{{TRACKING}}}}^FS\
         ^XZ",
        icon = WAREHOUSE_ICON_GFA,
    );

    let engine = ZplEngine::new(
        &zpl,
        Unit::Inches(4.0),
        Unit::Inches(2.5),
        Resolution::Dpi203,
    )?;

    let t_prep = Instant::now();
    let pages: Vec<LabelVars> = (1..=LABEL_COUNT)
        .map(|i| {
            let idx = (i - 1) % RECIPIENTS.len();
            LabelVars {
                seq: format!("{i:04}"),
                order_id: format!("ORD-2026-{i:05}"),
                tracking: format!("ZF{i:010}"),
                recipient: RECIPIENTS[idx],
                city: CITIES[idx],
                weight: format!("{:.2}", 0.45 + (i % 9) as f64 * 0.35),
                bin: format!("{}-{}", (b'A' + (i % 8) as u8) as char, (i % 24) + 1),
            }
        })
        .collect();
    let prep_elapsed = t_prep.elapsed();

    let t_render = Instant::now();
    let backend = PdfNativeBackend::new()
        .with_compression(Compression::fast())
        .with_title("ZPL-Forge Batch Demo");
    let pdf_bytes = engine.render_pages(backend, &pages)?;
    let render_elapsed = t_render.elapsed();

    let out_path = "examples/06_batch_multipage_pdf.pdf";
    std::fs::write(out_path, &pdf_bytes)?;

    let render_ms = render_elapsed.as_secs_f64() * 1000.0;
    let ms_per_page = render_ms / LABEL_COUNT as f64;
    let pages_per_sec = LABEL_COUNT as f64 / render_elapsed.as_secs_f64();
    let size_mb = pdf_bytes.len() as f64 / (1024.0 * 1024.0);

    println!("Batch PDF:    {out_path} ({LABEL_COUNT} pages, shared ^GF icon deduplicated)");
    println!(
        "Prep time:    {:.2} ms",
        prep_elapsed.as_secs_f64() * 1000.0
    );
    println!("Render time:  {render_ms:.2} ms");
    println!("Latency:      {ms_per_page:.3} ms/page");
    println!("Throughput:   {pages_per_sec:.1} pages/sec");
    println!("Output size:  {size_mb:.2} MB ({} bytes)", pdf_bytes.len());
    Ok(())
}
