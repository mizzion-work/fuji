//! A phone for the UI tests: the phone app's side of the link, on this machine.

use std::time::Duration;

use remote::client::{self, Client, Terminal};
use remote::net::{self, Network};
use remote::proto::{Request, Response, TerminalEvent, TerminalInput, TerminalsView};
use tokio::runtime::Runtime;

pub struct Phone {
    rt: Runtime,
    client: Client,
}

impl Phone {
    /// Pairs with the code Fuji shows.
    pub fn pair(code: &str) -> Self {
        let rt = Runtime::new().unwrap();
        let client = rt.block_on(async {
            let ep = client::endpoint(net::new_secret_key(), Network::Local)
                .await
                .unwrap();
            let computer = client::pair(&ep, code, "Test phone").await.unwrap();
            Client::new(ep, computer)
        });
        Self { rt, client }
    }

    fn request(&self, r: &Request) -> Result<Response, String> {
        self.rt
            .block_on(self.client.request(r))
            .map_err(|e| e.to_string())
    }

    pub fn terminals(&self) -> TerminalsView {
        match self.request(&Request::Terminals) {
            Ok(Response::Terminals(t)) => t,
            r => panic!("{r:?}"),
        }
    }

    /// Opens a shell in the first shared repository, or says why Fuji refused.
    pub fn open_shell(&self, token: &str) -> Result<u64, String> {
        let repo = match self.request(&Request::Overview)? {
            Response::Overview(o) => o.repos[0].id.clone(),
            r => panic!("{r:?}"),
        };
        match self.request(&Request::TerminalOpen {
            repo: Some(repo),
            key: None,
            token: token.into(),
            cols: 60,
            rows: 20,
        })? {
            Response::Created { id } => Ok(id),
            r => panic!("{r:?}"),
        }
    }

    pub fn attach(&self, id: u64) -> Terminal {
        self.rt
            .block_on(self.client.attach_terminal(id, 60, 20))
            .unwrap()
    }

    pub fn type_in(&self, t: &mut Terminal, text: &str) {
        let input = TerminalInput::Data { data: text.into() };
        self.rt.block_on(t.input.send(&input)).unwrap();
    }

    /// Reads `t` until Fuji says it ended.
    pub fn wait_ended(&self, t: &mut Terminal) {
        self.rt.block_on(async {
            let ended = async {
                while !matches!(
                    t.output.next().await,
                    Some(TerminalEvent::Ended { .. }) | None
                ) {}
            };
            tokio::time::timeout(Duration::from_secs(10), ended)
                .await
                .expect("the terminal to end in time");
        });
    }
}
