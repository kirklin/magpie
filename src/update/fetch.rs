use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use anyhow::{Result, ensure};
use reqwest::blocking::Client;

/// Downloads a file of at most `most` bytes, and tells how many are there.
pub fn fetch(address: &str, path: &Path, most: u64, mut progress: impl FnMut(u64)) -> Result<()> {
    // Nothing about the user or the computer.
    let client = Client::builder().user_agent("Magpie").build()?;
    let mut response = client.get(address).send()?.error_for_status()?;
    let mut file = File::create(path)?;
    let mut buffer = vec![0; 64 * 1024];
    let mut received = 0;
    loop {
        let count = response.read(&mut buffer)?;
        if count == 0 {
            file.sync_all()?;
            return Ok(());
        }
        received += count as u64;
        ensure!(received <= most, "{address} is larger than {most} bytes");
        file.write_all(&buffer[..count])?;
        progress(received);
    }
}
