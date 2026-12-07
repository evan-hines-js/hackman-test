//! Job execution publishes stages in memory. The timeline acknowledges numbered lines.
use anyhow::Result;
use reqwest::Client;
use serde_json::json;
use std::time::Duration;
use tokio::sync::watch;
use url::Url;

#[derive(Clone)]
pub struct JobLog(watch::Sender<Vec<String>>);

impl JobLog {
    pub fn write(&self, message: impl Into<String>) {
        self.0.send_modify(|lines| lines.push(message.into()));
    }
}

pub struct Feed<'a> {
    http: Client,
    url: Url,
    token: &'a str,
    lines: watch::Receiver<Vec<String>>,
    acknowledged: usize,
}

impl<'a> Feed<'a> {
    pub fn open(http: Client, url: Url, token: &'a str) -> (JobLog, Self) {
        let (tx, lines) = watch::channel(Vec::new());
        (
            JobLog(tx),
            Self {
                http,
                url,
                token,
                lines,
                acknowledged: 0,
            },
        )
    }

    pub async fn flush(&mut self) -> Result<()> {
        let pending = self.lines.borrow_and_update()[self.acknowledged..].to_vec();
        if !pending.is_empty() {
            self.http
                .post(self.url.clone())
                .bearer_auth(self.token)
                .timeout(Duration::from_secs(5))
                .json(&json!({"startLine": self.acknowledged + 1, "value": pending}))
                .send()
                .await?
                .error_for_status()?;
            self.acknowledged += pending.len();
        }
        Ok(())
    }

    pub async fn follow(&mut self) {
        let mut pause = 1;
        loop {
            match self.flush().await {
                Ok(()) if self.lines.changed().await.is_err() => return,
                Ok(()) => pause = 1,
                Err(error) if super::transient(&error) => {
                    tokio::time::sleep(Duration::from_secs(pause)).await;
                    pause = (pause * 2).min(5);
                }
                Err(error) => {
                    eprintln!("timeline rejected live progress: {error}");
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    fn serve(listener: TcpListener) {
        for (attempt, expected) in [
            vec!["accepted"],
            vec!["accepted", "started"],
            vec!["finished"],
        ]
        .iter()
        .enumerate()
        {
            let (socket, _) = listener.accept().unwrap();
            let mut request = BufReader::new(socket);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert!(request.read_line(&mut headers).unwrap() > 0);
            }
            let count = headers
                .to_ascii_lowercase()
                .lines()
                .find_map(|l| l.strip_prefix("content-length: ").map(str::parse::<usize>))
                .unwrap()
                .unwrap();
            let mut body = vec![0; count];
            request.read_exact(&mut body).unwrap();
            let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(
                payload,
                json!({"startLine":if attempt==2 {3} else {1}, "value":expected})
            );
            if attempt > 0 {
                request
                    .get_mut()
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap();
            }
        }
    }

    #[tokio::test]
    async fn lost_acknowledgement_replays_the_same_line_numbers() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/feed", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        let server = std::thread::spawn(move || serve(listener));
        let (log, mut feed) = Feed::open(Client::new(), url, "test");
        log.write("accepted");
        assert!(feed.flush().await.is_err());
        log.write("started");
        feed.flush().await.unwrap();
        log.write("finished");
        feed.flush().await.unwrap();
        feed.flush().await.unwrap();
        server.join().unwrap();
    }
}
