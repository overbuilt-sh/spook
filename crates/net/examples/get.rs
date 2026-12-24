//! `cargo run -p spook-net --example get -- <address>...`
//!
//! Loads addresses one after the other and says how long each took.

use spook_net::{Client, Request, Url};
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::default();
    for address in std::env::args().skip(1) {
        let request = Request::get(Url::parse(&address)?, None);
        let start = Instant::now();
        match client.fetch(&request) {
            Ok(response) => {
                let (status, size) = (response.status, response.body.len());
                println!("{:>9.1?}  {status}  {size:>8}  {address}", start.elapsed());
            }
            Err(error) => println!("{:>9.1?}  {error}  {address}", start.elapsed()),
        }
    }
    Ok(())
}
