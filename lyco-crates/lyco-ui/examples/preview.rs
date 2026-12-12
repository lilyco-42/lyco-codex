use lyco_ui::BrandConfig;
use lyco_ui::SessionSummary;
use lyco_ui::render_qr_card;
use lyco_ui::render_welcome;

fn main() {
    let brand = BrandConfig::load_default().expect("load default brand.toml");
    let summary = SessionSummary {
        version: "0.1.0".into(),
        model: "deepseek-v4.1-flash".into(),
        endpoint: brand.default_endpoint.clone(),
        directory: "~/code/lyco-codex".into(),
    };

    println!("=== INITIAL WELCOME SCREEN (92 cols · Minimalist + Braille Lily) ===\n");
    for line in render_welcome(&brand, &summary, 92).expect("render welcome") {
        println!("{line}");
    }

    println!("\n=== ON-DEMAND /qr (/二维码) OVERLAY ===\n");
    for line in render_qr_card(&brand, 92).expect("render qr card") {
        println!("{line}");
    }
}
