// SPDX-License-Identifier: Apache-2.0
//! Tries to break out of the light wall on this computer and says what held. Ends with 1 when something got through.
#[cfg(target_os = "linux")]
fn main() {
    nuah_wall::break_out_if_asked();
    let me = std::env::current_exe().expect("a program has a path");
    let began = std::time::Instant::now();
    let p = nuah_wall::prove(&nuah_wall::Light, &me, &std::env::temp_dir());
    for (name, held) in &p.tried {
        println!("{} {name}", if *held { "held " } else { "BROKE" });
    }
    println!(
        "Linux {}: {} of {} held, {} ms",
        p.kernel,
        p.tried.len() - p.broken().len(),
        p.tried.len(),
        began.elapsed().as_millis()
    );
    std::process::exit(!p.holds as i32)
}
#[cfg(not(target_os = "linux"))]
fn main() {}
