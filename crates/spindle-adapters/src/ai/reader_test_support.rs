//! Loopback model fixtures for the isolated reader completion tests.
use super::{ModelRouter, default_routes, extract_reader_sim_prior_echo, local_completion};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// OpenAI-compatible loopback service for reader tests. Its accept task runs
/// until the test's Tokio runtime shuts down.
pub struct ReaderHttpFixture {
    endpoint: String,
    requests: Arc<Mutex<Vec<Value>>>,
}

impl ReaderHttpFixture {
    pub async fn install(router: &ModelRouter, dir: &Path, route: &str) -> PathBuf {
        let fixture = Self::start().await;
        let path = fixture.write_config(
            dir,
            route,
            "fixture-reader",
            &["general", "teen", "mature", "explicit"],
        );
        router.configure(path.to_str()).unwrap();
        path
    }

    pub async fn start() -> Self {
        Self::start_with_response(|_| None).await
    }

    /// Override the response for selected chapter prose; `None` uses the default fixture.
    pub async fn start_with_response(
        respond: impl Fn(&str) -> Option<Value> + Send + Sync + 'static,
    ) -> Self {
        let respond = Arc::new(respond);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        tokio::spawn({
            let requests = Arc::clone(&requests);
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let requests = Arc::clone(&requests);
                    let respond = Arc::clone(&respond);
                    tokio::spawn(async move {
                        let _ = serve_reader(stream, &requests, respond.as_ref()).await;
                    });
                }
            }
        });
        Self { endpoint, requests }
    }

    pub fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }

    /// Agent and route entries that can be appended to an existing config.
    pub fn route_config(&self, route: &str, model: &str, ratings: &[&str]) -> String {
        format!(
            r#"
[[agents]]
id = "inline-reader-fixture"
name = "Inline Reader Fixture"
provider = "openai-compatible"
endpoint = "{endpoint}"
model = "{model}"
ratings = {ratings:?}

[[routing]]
route = "{route}"
agent = "inline-reader-fixture"
"#,
            endpoint = self.endpoint,
        )
    }

    pub fn write_config(&self, dir: &Path, route: &str, model: &str, ratings: &[&str]) -> PathBuf {
        let path = dir.join("inline-reader-fixture.toml");
        let routing = self.route_config(route, model, ratings);
        std::fs::write(&path, format!("[health_check]\nenabled = false\n{routing}")).unwrap();
        path
    }
}

async fn serve_reader(
    stream: TcpStream,
    requests: &Mutex<Vec<Value>>,
    respond: &impl Fn(&str) -> Option<Value>,
) -> anyhow::Result<()> {
    let mut reader = BufReader::new(stream);
    let mut headers = String::new();
    let mut content_length = None;
    loop {
        headers.clear();
        if reader.read_line(&mut headers).await? == 0 || headers == "\r\n" {
            break;
        }
        if let Some((name, value)) = headers.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = Some(value.trim().parse()?);
        }
    }
    let mut body = vec![0; content_length.unwrap_or(0)];
    reader.read_exact(&mut body).await?;
    let request: Value = serde_json::from_slice(&body)?;
    let prompt = request["messages"][1]["content"].as_str().unwrap();
    let chapter = prompt
        .split_once("\nNEXT CHAPTER (scenes in spine order):\n")
        .map_or("", |(_, chapter)| chapter);
    let output = if let Some(response) = respond(chapter) {
        response.to_string()
    } else if chapter.contains("MOCK_READER_MALFORMED") {
        "unparseable fixture response".to_owned()
    } else if chapter.contains("MOCK_READER_NOTES_ECHO") {
        json!({
            "engagement": "steady",
            "notes": format!("The reader stays with the story. PRIOR:{}", extract_reader_sim_prior_echo(prompt)),
            "concerns": []
        }).to_string()
    } else {
        local_completion(&default_routes()["review"], prompt)?
    };
    let body = json!({
        "model": request["model"],
        "choices": [{"message": {"content": output}, "finish_reason": "stop"}]
    })
    .to_string();
    requests.lock().unwrap().push(request);
    let mut stream = reader.into_inner();
    stream.write_all(format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    ).as_bytes()).await?;
    Ok(())
}
