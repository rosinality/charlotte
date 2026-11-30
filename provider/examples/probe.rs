//! Connect to a socket as Charlotte would and search (spike/test helper).
//!   probe <socket> <identifier> [query]   (release: same-team check)
use charlotte_provider::{Client, Trust};
use std::time::{Duration, Instant};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let trust = if a[2] == "-" {
        #[cfg(debug_assertions)]
        {
            Trust::same_user_for_development()
        }
        #[cfg(not(debug_assertions))]
        {
            panic!("release builds check signatures")
        }
    } else {
        Trust::same_team(&a[2])
    };
    let t = Instant::now();
    match Client::connect(a[1].as_ref(), &trust, Duration::from_secs(2), |s| println!("push {s:?}")) {
        Ok(c) => {
            println!("connected in {} ms, status {:?}", t.elapsed().as_millis(), c.status());
            let t = Instant::now();
            let rows = c.search(a.get(3).map(String::as_str).unwrap_or(""), Duration::from_millis(300));
            println!("search in {} us: {:?}", t.elapsed().as_micros(), rows.map(|r| r.len()));
        }
        Err(e) => println!("error: {e}"),
    }
}
