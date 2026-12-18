//! A stand-in for the phone app, for trying phone access from a terminal:
//!
//! ```sh
//! cargo run -p remote --example phone -- FUJI2…   # the code under the QR code
//! ```
//!
//! Pairs with the Fuji showing the code, then prints what the phone's Inbox
//! would list.

use remote::client::{self, Client};
use remote::net::{self, Network};
use remote::proto::{Request, Response};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let code = std::env::args()
        .nth(1)
        .ok_or("usage: phone <pairing code>")?;
    let endpoint = client::endpoint(net::new_secret_key(), Network::Internet).await?;
    let computer = client::pair(&endpoint, code.trim(), "Terminal phone").await?;
    println!("✓ Paired with {}", computer.name);
    let client = Client::new(endpoint, computer);
    let hello = client
        .hello("Terminal phone", env!("CARGO_PKG_VERSION"))
        .await?;
    println!("{} runs Fuji {}", hello.computer, hello.fuji_version);
    match client.request(&Request::Overview).await? {
        Response::Overview(o) => {
            for repo in o.repos {
                println!("{} ({} worktrees)", repo.name, repo.items.len());
                for item in repo.items {
                    println!(
                        "  {} {}  {}  {}",
                        item.glyph, item.label, item.key, item.title
                    );
                    if let Some(q) = item.question {
                        println!("    ? {q}");
                    }
                }
            }
        }
        other => return Err(client::unexpected(&other).into()),
    }
    Ok(())
}
