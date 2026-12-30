use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Html;
use axum::routing::{get, post};
use axum::{Form, Router};
use ethers_core::types::transaction::eip712::TypedData;
use ethers_signers::{LocalWallet, Signer};
use serde::Deserialize;
use std::env;
use std::net::SocketAddr;
use std::time::Duration;

const BENCH_KEY: &str = "0x380eb0f3d505f087e438eca80bc4df9a7faa24f868e69fc0440261a0fc0567dc";
const DEFAULT_GATEWAY: &str = "http://127.0.0.1:3000";

#[derive(Clone)]
struct AppState {
    client: reqwest::Client,
    gateway: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PaymentContext {
    recipient: String,
    token: String,
    amount: String,
    nonce: String,
    chain_id: u64,
    timestamp: u64,
}

#[derive(Deserialize)]
struct Challenge {
    #[serde(rename = "paymentContext")]
    payment_context: PaymentContext,
}

#[derive(Deserialize)]
struct Input {
    text: String,
}

fn build_client() -> reqwest::Client {
    // Stay above the gateway default request timeout of 60 seconds.
    reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn app_state(gateway: String) -> AppState {
    AppState {
        client: build_client(),
        gateway,
    }
}

async fn index() -> Html<String> {
    page("", "")
}

async fn summarize(State(state): State<AppState>, Form(input): Form<Input>) -> Html<String> {
    let url = format!("{}/api/ai/summarize", state.gateway.trim_end_matches('/'));
    let response = match state
        .client
        .post(&url)
        .json(&serde_json::json!({ "text": input.text }))
        .send()
        .await
    {
        Ok(response) if response.status() == StatusCode::PAYMENT_REQUIRED => {
            match response.json::<Challenge>().await {
                Ok(challenge) => {
                    let details = payment_details(&challenge.payment_context);
                    match paid_retry(&state, &url, &input.text, &challenge.payment_context).await {
                        Ok(retry) if retry.status().is_success() => {
                            format!("{details}{}", show_success(retry).await)
                        }
                        Ok(retry) => format!("{details}{}", show_error(retry).await),
                        Err(error) => {
                            format!("{details}<p>Gateway request failed: {}</p>", escape(&error))
                        }
                    }
                }
                Err(error) => format!(
                    "<p>Invalid 402 payment challenge: {}</p>",
                    escape(&error.to_string())
                ),
            }
        }
        Ok(response) if response.status().is_success() => show_success(response).await,
        Ok(response) => show_error(response).await,
        Err(error) => format!(
            "<p>Gateway request failed: {}</p>",
            escape(&error.to_string())
        ),
    };
    page(&input.text, &response)
}

async fn paid_retry(
    state: &AppState,
    url: &str,
    text: &str,
    ctx: &PaymentContext,
) -> Result<reqwest::Response, String> {
    let wallet: LocalWallet = BENCH_KEY
        .parse()
        .map_err(|error: ethers_signers::WalletError| error.to_string())?;
    let wallet = wallet.with_chain_id(ctx.chain_id);
    let typed = payment_typed_data(ctx)?;
    let signature = wallet
        .sign_typed_data(&typed)
        .await
        .map_err(|error| error.to_string())?;
    // Verifier accepts the 65-byte ethers encoding: r || s || v.
    let encoded = format!("0x{}", hex::encode(signature.to_vec()));
    state
        .client
        .post(url)
        .json(&serde_json::json!({ "text": text }))
        .header("X-402-Signature", encoded)
        .header("X-402-Nonce", &ctx.nonce)
        .header("X-402-Timestamp", ctx.timestamp.to_string())
        .send()
        .await
        .map_err(|error| error.to_string())
}

fn payment_typed_data(ctx: &PaymentContext) -> Result<TypedData, String> {
    let value = serde_json::json!({
        "domain": {
            "name": "MicroAI Paygate",
            "version": "1",
            "chainId": ctx.chain_id,
            "verifyingContract": "0x0000000000000000000000000000000000000000"
        },
        "types": {
            "Payment": [
                { "name": "recipient", "type": "address" },
                { "name": "token", "type": "string" },
                { "name": "amount", "type": "string" },
                { "name": "nonce", "type": "string" },
                { "name": "timestamp", "type": "uint256" }
            ]
        },
        "primaryType": "Payment",
        "message": {
            "recipient": ctx.recipient,
            "token": ctx.token,
            "amount": ctx.amount,
            "nonce": ctx.nonce,
            "timestamp": ctx.timestamp
        }
    });
    serde_json::from_value(value).map_err(|error| error.to_string())
}

async fn show_success(response: reqwest::Response) -> String {
    let status = response.status();
    match response.json::<serde_json::Value>().await {
        Ok(value) => {
            let result = value
                .get("result")
                .and_then(|item| item.as_str())
                .unwrap_or("")
                .to_owned();
            if result.is_empty() {
                format!(
                    "<p>Gateway returned {}: {}</p>",
                    status,
                    escape(&value.to_string())
                )
            } else {
                format!("<p>{}</p>", escape(&result))
            }
        }
        Err(error) => format!(
            "<p>Gateway returned {}: {}</p>",
            status,
            escape(&error.to_string())
        ),
    }
}

async fn show_error(response: reqwest::Response) -> String {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    let excerpt: String = body.chars().take(500).collect();
    format!("<p>Gateway returned {}: {}</p>", status, escape(&excerpt))
}

async fn health() -> &'static str {
    "ok"
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn payment_details(ctx: &PaymentContext) -> String {
    format!(
        "<h2>Payment required</h2><dl>\
<dt>recipient</dt><dd>{recipient}</dd>\
<dt>token</dt><dd>{token}</dd>\
<dt>amount</dt><dd>{amount}</dd>\
<dt>chainId</dt><dd>{chain_id}</dd>\
<dt>nonce</dt><dd>{nonce}</dd>\
<dt>timestamp</dt><dd>{timestamp}</dd>\
</dl>",
        recipient = escape(&ctx.recipient),
        token = escape(&ctx.token),
        amount = escape(&ctx.amount),
        chain_id = ctx.chain_id,
        nonce = escape(&ctx.nonce),
        timestamp = ctx.timestamp,
    )
}

fn page(text: &str, status: &str) -> Html<String> {
    Html(format!(
        "<!doctype html>\
<html lang=\"en\">\
<head>\
<meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<title>MicroAI Summarize</title>\
<style>\
body {{ font: 16px/1.45 system-ui, sans-serif; max-width: 40rem; margin: 2.5rem auto; padding: 0 1rem; color: #1f2933; }}\
textarea {{ box-sizing: border-box; width: 100%; min-height: 10rem; padding: 0.75rem; font: inherit; }}\
button {{ margin-top: 0.75rem; padding: 0.55rem 1rem; }}\
[role=status] {{ margin-top: 1.25rem; }}\
dl {{ display: grid; grid-template-columns: 8rem 1fr; gap: 0.25rem 0.75rem; }}\
dt {{ color: #52606d; }}\
</style>\
</head>\
<body>\
<h1>Summarize text</h1>\
<form method=\"post\" action=\"/summarize\">\
<label for=\"text\">Text to summarize</label>\
<textarea id=\"text\" name=\"text\" required>{text}</textarea>\
<button type=\"submit\">Summarize</button>\
</form>\
<section role=\"status\" aria-live=\"polite\">{status}</section>\
</body>\
</html>",
        text = escape(text),
        status = status,
    ))
}

fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/summarize", post(summarize))
        .route("/healthz", get(health))
        .with_state(state)
}

#[tokio::main]
async fn main() {
    let gateway = env::var("GATEWAY_URL").unwrap_or_else(|_| DEFAULT_GATEWAY.to_owned());
    let addr = SocketAddr::from(([127, 0, 0, 1], 3001));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("failed to bind {addr}: {error}");
            std::process::exit(1);
        }
    };
    if let Err(error) = axum::serve(listener, router(app_state(gateway))).await {
        eprintln!("server stopped: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{HeaderMap, Request};
    use axum::Json;
    use ethers_core::types::Signature;
    use http_body_util::BodyExt;
    use std::str::FromStr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tower::ServiceExt;

    #[tokio::test]
    #[ignore = "requires the loopback stack runner"]
    async fn local_stack_signed_retry_returns_receipt() {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        let state = AppState {
            client,
            gateway: DEFAULT_GATEWAY.to_owned(),
        };
        let url = format!("{}/api/ai/summarize", state.gateway);
        let text = "Local stack smoke test";
        let response = state
            .client
            .post(&url)
            .json(&serde_json::json!({ "text": text }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PAYMENT_REQUIRED);
        let challenge: Challenge = response.json().await.unwrap();
        let retry = paid_retry(&state, &url, text, &challenge.payment_context)
            .await
            .unwrap();
        assert_eq!(retry.status(), StatusCode::OK);
        assert!(retry
            .headers()
            .get("X-402-Receipt")
            .is_some_and(|receipt| !receipt.is_empty()));
        let body: serde_json::Value = retry.json().await.unwrap();
        assert_eq!(
            body["result"],
            "Rust stack stub summary. Second sentence is fixed."
        );
    }

    struct StubState {
        hits: AtomicUsize,
        signature: Mutex<String>,
        nonce: Mutex<String>,
        timestamp: Mutex<String>,
    }

    const RECIPIENT: &str = "0x2cAF48b4BA1C58721a85dFADa5aC01C2DFa62219";
    const NONCE: &str = "nonce-local-402";
    const TIMESTAMP: u64 = 1_700_000_000;

    async fn stub(
        State(state): State<Arc<StubState>>,
        headers: HeaderMap,
    ) -> (StatusCode, Json<serde_json::Value>) {
        if state.hits.fetch_add(1, Ordering::SeqCst) == 0 {
            return (
                StatusCode::PAYMENT_REQUIRED,
                Json(serde_json::json!({
                    "error": "Payment Required",
                    "paymentContext": {
                        "recipient": RECIPIENT,
                        "token": "USDC",
                        "amount": "0.001",
                        "nonce": NONCE,
                        "chainId": 84532,
                        "timestamp": TIMESTAMP
                    }
                })),
            );
        }
        if let Some(value) = headers.get("x-402-signature").and_then(|v| v.to_str().ok()) {
            *state.signature.lock().expect("signature lock") = value.to_owned();
        }
        if let Some(value) = headers.get("x-402-nonce").and_then(|v| v.to_str().ok()) {
            *state.nonce.lock().expect("nonce lock") = value.to_owned();
        }
        if let Some(value) = headers.get("x-402-timestamp").and_then(|v| v.to_str().ok()) {
            *state.timestamp.lock().expect("timestamp lock") = value.to_owned();
        }
        (
            StatusCode::OK,
            Json(serde_json::json!({ "result": "stub summary" })),
        )
    }

    async fn body_text(response: axum::response::Response) -> String {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn local_gateway_402_then_200_displays_result() {
        let state = Arc::new(StubState {
            hits: AtomicUsize::new(0),
            signature: Mutex::new(String::new()),
            nonce: Mutex::new(String::new()),
            timestamp: Mutex::new(String::new()),
        });
        let gateway = Router::new()
            .route("/api/ai/summarize", post(stub))
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, gateway).await.unwrap();
        });

        let response = router(app_state(format!("http://{addr}")))
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/summarize")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from("text=hello"))
                    .unwrap(),
            )
            .await
            .unwrap();
        let html = body_text(response).await;
        server.abort();

        assert!(html.contains("stub summary"), "{html}");
        assert!(html.contains(RECIPIENT), "{html}");
        assert!(html.contains("USDC"), "{html}");
        assert!(html.contains("0.001"), "{html}");
        assert!(html.contains("84532"), "{html}");
        assert!(html.contains(NONCE), "{html}");
        assert!(html.contains(&TIMESTAMP.to_string()), "{html}");
        assert_eq!(state.hits.load(Ordering::SeqCst), 2);
        assert_eq!(state.nonce.lock().unwrap().as_str(), NONCE);
        assert_eq!(
            state.timestamp.lock().unwrap().as_str(),
            TIMESTAMP.to_string().as_str()
        );

        let signature = state.signature.lock().unwrap().clone();
        let recovered = Signature::from_str(&signature)
            .unwrap()
            .recover_typed_data(
                &payment_typed_data(&PaymentContext {
                    recipient: RECIPIENT.to_owned(),
                    token: "USDC".to_owned(),
                    amount: "0.001".to_owned(),
                    nonce: NONCE.to_owned(),
                    chain_id: 84532,
                    timestamp: TIMESTAMP,
                })
                .unwrap(),
            )
            .unwrap();
        let wallet: LocalWallet = BENCH_KEY.parse().unwrap();
        assert_eq!(recovered, wallet.address());
    }

    #[tokio::test]
    async fn healthz_returns_ok() {
        let response = router(app_state(DEFAULT_GATEWAY.to_owned()))
            .oneshot(
                Request::builder()
                    .uri("/healthz")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_text(response).await, "ok");
    }

    #[tokio::test]
    async fn index_has_form_and_status() {
        let response = router(app_state(DEFAULT_GATEWAY.to_owned()))
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let html = body_text(response).await;
        assert!(html.contains("<textarea"));
        assert!(html.contains("action=\"/summarize\""));
        assert!(html.contains("role=\"status\""));
        assert!(html.contains("name=\"text\""));
    }
}
