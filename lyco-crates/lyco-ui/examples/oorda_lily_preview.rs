use std::io::Write;
use std::thread;
use std::time::Duration;

use lyco_ui::oorda_fx::BrailleRain;
use lyco_ui::oorda_fx::BrailleStageSet;
use lyco_ui::oorda_fx::OordaStage;
use lyco_ui::oorda_fx::render_preview_frame;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let snapshot = args.iter().any(|a| a == "--snapshot");
    let no_rain = args.iter().any(|a| a == "--no-rain");
    let set = BrailleStageSet::default_lily();
    let mut rain = BrailleRain::new(set.width, set.height, 16);

    if snapshot {
        let frame = render_preview_frame(
            &set,
            OordaStage::Decide,
            OordaStage::Act,
            1.0,
            40,
            if no_rain { None } else { Some(&rain) },
        );
        print!("{frame}");
        return;
    }

    let mut stdout = std::io::stdout();
    let _ = write!(stdout, "\x1b[?25l\x1b[2J");
    let _ = stdout.flush();

    let stages = OordaStage::ALL;
    let mut tick: usize = 0;
    let frames_per_morph: usize = 12;
    let frames_per_hold: usize = 28;
    let cycle_len = frames_per_morph + frames_per_hold;
    let total_cycles = stages.len() * 2;

    for _ in 0..(cycle_len * total_cycles) {
        let step_idx = (tick / cycle_len) % stages.len();
        let prev_idx = (step_idx + stages.len() - 1) % stages.len();
        let local = tick % cycle_len;
        let morph_t = if local < frames_per_morph {
            local as f32 / frames_per_morph as f32
        } else {
            1.0
        };
        let speed_scale = match stages[step_idx] {
            OordaStage::Observe => 0.4,
            OordaStage::Orient => 0.6,
            OordaStage::Research => 1.1,
            OordaStage::Decide => 0.3,
            OordaStage::Act => 1.0,
        };
        if !no_rain {
            rain.step(speed_scale);
        }
        let frame = render_preview_frame(
            &set,
            stages[prev_idx],
            stages[step_idx],
            morph_t,
            tick,
            if no_rain { None } else { Some(&rain) },
        );
        let _ = write!(
            stdout,
            "\x1b[H{frame}\x1b[2m  (Ctrl+C 退出预览 · 加 --no-rain 可关闭微雨)\x1b[0m\x1b[K"
        );
        let _ = stdout.flush();
        tick += 1;
        thread::sleep(Duration::from_millis(60));
    }

    let _ = write!(stdout, "\x1b[?25h\n");
    let _ = stdout.flush();
}
