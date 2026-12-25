use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use k256::ecdsa::{RecoveryId, Signature, SigningKey};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use sha3::Keccak256;
use std::{
    env,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const DEFAULT_RECIPIENT: &str = "0x2cAF48b4BA1C58721a85dFADa5aC01C2DFa62219";
const TEST_RECIPIENT: &str = "0x1234567890123456789012345678901234567890";
const DEFAULT_KEY: &str = "380eb0f3d505f087e438eca80bc4df9a7faa24f868e69fc0440261a0fc0567dc";
const ENDPOINT: &str = "/api/ai/summarize";
const VERIFIER_TIMEOUT: Duration = Duration::from_secs(2);
const MODEL_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone)]
struct AppState {
    config: Config,
    upstream: Arc<dyn Upstream>,
}

#[async_trait::async_trait]
trait Upstream: Send + Sync {
    async fn verify(&self, context: &PaymentContext, signature: &str)
    -> Result<VerifyResponse, ()>;
    async fn summarize(&self, model: &str, prompt: &str) -> Result<String, ()>;
}

struct HttpUpstream {
    client: reqwest::Client,
    config: Config,
}

#[async_trait::async_trait]
impl Upstream for HttpUpstream {
    async fn verify(
        &self,
        context: &PaymentContext,
        signature: &str,
    ) -> Result<VerifyResponse, ()> {
        let body = verify_request_json(context, signature).map_err(|_| ())?;
        let response = self
            .client
            .post(format!("{}/verify", self.config.verifier_url))
            .timeout(self.config.verifier_timeout)
            .header(
                reqwest::header::CONTENT_TYPE,
                reqwest::header::HeaderValue::from_static("application/json"),
            )
            .body(body)
            .send()
            .await
            .map_err(|_| ())?;
        let success_status = response.status().is_success();
        let body = response.json::<VerifyResponse>().await.map_err(|_| ())?;
        if success_status || is_verifier_business_rejection(&body) {
            Ok(body)
        } else {
            Err(())
        }
    }

    async fn summarize(&self, model: &str, prompt: &str) -> Result<String, ()> {
        let response = self
            .client
            .post(format!("{}/api/generate", self.config.ollama_url))
            .timeout(self.config.model_timeout)
            .json(&json!({"model":model, "prompt":prompt, "stream":false}))
            .send()
            .await
            .map_err(|_| ())?;
        if !response.status().is_success() {
            return Err(());
        }
        response
            .json::<Value>()
            .await
            .map_err(|_| ())?
            .get("response")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or(())
    }
}

#[derive(Clone)]
struct Config {
    verifier_url: String,
    ollama_url: String,
    ollama_model: String,
    private_key: String,
    recipient: String,
    amount: String,
    chain_id: u64,
    verifier_timeout: Duration,
    model_timeout: Duration,
}

impl Config {
    fn from_env() -> Result<Self, String> {
        let verifier_url = required("VERIFIER_URL")?;
        let private_key = normalize_private_key(&required("SERVER_WALLET_PRIVATE_KEY")?)?;
        let recipient = checksum_address(
            &env::var("RECIPIENT_ADDRESS").unwrap_or_else(|_| DEFAULT_RECIPIENT.to_string()),
        )?;
        let chain_id = env::var("CHAIN_ID")
            .unwrap_or_else(|_| "84532".into())
            .parse::<u64>()
            .map_err(|_| "CHAIN_ID must be a positive integer".to_string())?;
        if chain_id == 0 {
            return Err("CHAIN_ID must be a positive integer".into());
        }
        if env::var("AI_PROVIDER").unwrap_or_else(|_| "ollama".into()) != "ollama" {
            return Err("AI_PROVIDER must be ollama".into());
        }
        if env::var("RECEIPT_STORE").unwrap_or_else(|_| "memory".into()) != "memory" {
            return Err("RECEIPT_STORE must be memory".into());
        }
        Ok(Self {
            verifier_url: verifier_url.trim_end_matches('/').to_string(),
            ollama_url: env::var("OLLAMA_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:11434".into())
                .trim_end_matches('/')
                .to_string(),
            ollama_model: env::var("OLLAMA_MODEL").unwrap_or_else(|_| "llama2".into()),
            private_key,
            recipient,
            verifier_timeout: VERIFIER_TIMEOUT,
            model_timeout: MODEL_TIMEOUT,
            amount: env::var("PAYMENT_AMOUNT").unwrap_or_else(|_| "0.001".into()),
            chain_id,
        })
    }
}

fn required(name: &str) -> Result<String, String> {
    let value = env::var(name).unwrap_or_default();
    if value.trim().is_empty() {
        Err(format!("{name} is required"))
    } else {
        Ok(value)
    }
}

fn normalize_private_key(key: &str) -> Result<String, String> {
    let key = key.strip_prefix("0x").unwrap_or(key);
    let bytes =
        hex::decode(key).map_err(|_| "SERVER_WALLET_PRIVATE_KEY must be hex".to_string())?;
    if bytes.len() != 32 || SigningKey::from_slice(&bytes).is_err() {
        return Err("SERVER_WALLET_PRIVATE_KEY must be a valid 32-byte secp256k1 key".into());
    }
    Ok(hex::encode(bytes))
}

fn checksum_address(address: &str) -> Result<String, String> {
    let raw = address
        .strip_prefix("0x")
        .or_else(|| address.strip_prefix("0X"))
        .ok_or_else(|| "RECIPIENT_ADDRESS must start with 0x".to_string())?;
    if raw.len() != 40 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("RECIPIENT_ADDRESS must be a 20-byte hex address".into());
    }
    let lower = raw.to_ascii_lowercase();
    let hash = Keccak256::digest(lower.as_bytes());
    let mut output = String::with_capacity(42);
    output.push_str("0x");
    for (i, ch) in lower.chars().enumerate() {
        let nibble = if i % 2 == 0 {
            hash[i / 2] >> 4
        } else {
            hash[i / 2] & 0x0f
        };
        output.push(if ch.is_ascii_alphabetic() && nibble >= 8 {
            ch.to_ascii_uppercase()
        } else {
            ch
        });
    }
    Ok(output)
}

#[derive(Debug, Serialize, Deserialize, Clone)]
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
struct SummarizeRequest {
    text: String,
}

#[derive(Serialize)]
struct VerifyRequest<'a> {
    context: &'a PaymentContext,
    signature: &'a str,
}

fn verify_request_json(context: &PaymentContext, signature: &str) -> Result<Vec<u8>, String> {
    serde_json::to_vec(&VerifyRequest { context, signature }).map_err(|err| err.to_string())
}

#[derive(Deserialize)]
struct VerifyResponse {
    #[serde(default)]
    is_valid: bool,
    #[serde(default)]
    recovered_address: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_code: Option<String>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Receipt {
    id: String,
    version: String,
    timestamp: String,
    payment: PaymentDetails,
    service: ServiceDetails,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct PaymentDetails {
    payer: String,
    recipient: String,
    amount: String,
    token: String,
    chain_id: u64,
    nonce: String,
}

#[derive(Serialize, Deserialize, Clone)]
struct ServiceDetails {
    endpoint: String,
    request_hash: String,
    response_hash: String,
}

#[derive(Serialize, Deserialize, Clone)]
struct SignedReceipt {
    receipt: Receipt,
    signature: String,
    server_public_key: String,
}

async fn healthz() -> Json<Value> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    Json(json!({"status":"ok", "service":"gateway", "timestamp":timestamp}))
}

async fn summarize(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let signature = headers
        .get("X-402-Signature")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let nonce = headers
        .get("X-402-Nonce")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if signature.is_empty() || nonce.is_empty() {
        let context = PaymentContext {
            recipient: state.config.recipient.clone(),
            token: "USDC".into(),
            amount: state.config.amount.clone(),
            nonce: uuid_v4(),
            chain_id: state.config.chain_id,
            timestamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        };
        return (StatusCode::PAYMENT_REQUIRED, Json(json!({"error":"Payment Required", "message":"Please sign the payment context", "paymentContext":context}))).into_response();
    }
    let Some(timestamp) = headers
        .get("X-402-Timestamp")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
    else {
        return api_error(StatusCode::BAD_REQUEST, "invalid_timestamp");
    };
    let context = PaymentContext {
        recipient: state.config.recipient.clone(),
        token: "USDC".into(),
        amount: state.config.amount.clone(),
        nonce: nonce.to_string(),
        chain_id: state.config.chain_id,
        timestamp,
    };
    let verify_response = match state.upstream.verify(&context, signature).await {
        Ok(body) => body,
        Err(()) => return api_error(StatusCode::BAD_GATEWAY, "verification_unavailable"),
    };
    let recovered = verify_response
        .recovered_address
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_string();
    if verify_response.is_valid && recovered.is_empty() {
        return api_error(StatusCode::BAD_GATEWAY, "verification_unavailable");
    }
    if !verify_response.is_valid {
        let error_code = verify_response.error_code.as_deref().unwrap_or("");
        let code = match error_code {
            "chain_id_mismatch" | "timestamp_expired" | "timestamp_future"
            | "timestamp_missing" => StatusCode::BAD_REQUEST,
            "nonce_already_used" => StatusCode::CONFLICT,
            "invalid_signature" => StatusCode::FORBIDDEN,
            _ => StatusCode::FORBIDDEN,
        };
        let error = match error_code {
            "chain_id_mismatch" => "chain_id_mismatch",
            "timestamp_expired" | "timestamp_future" | "timestamp_missing" => "invalid_timestamp",
            "nonce_already_used" => "nonce_already_used",
            _ => "invalid_signature",
        };
        return api_error(code, error);
    }
    let request: SummarizeRequest = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error":"Invalid request body"})),
            )
                .into_response();
        }
    };
    if request.text.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Invalid request", "message":"text field cannot be empty"})),
        )
            .into_response();
    }
    let prompt = format!("Summarize this text in 2 sentences: {}", request.text);
    let ai_result = match state
        .upstream
        .summarize(&state.config.ollama_model, &prompt)
        .await
    {
        Ok(result) => result,
        Err(()) => return api_error(StatusCode::BAD_GATEWAY, "upstream_unavailable"),
    };
    let response_body = match json_bytes_go(&json!({"result": ai_result})) {
        Ok(body) => body,
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "response_encoding_failed",
            );
        }
    };
    let receipt = match make_receipt(&state.config, &context, &recovered, &body, &response_body) {
        Ok(receipt) => receipt,
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "receipt_generation_failed",
            );
        }
    };
    let encoded = match json_bytes_go(&receipt) {
        Ok(bytes) => STANDARD.encode(bytes),
        Err(_) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, "receipt_encoding_failed"),
    };
    let mut response = (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        response_body,
    )
        .into_response();
    if let Ok(value) = encoded.parse() {
        response.headers_mut().insert("X-402-Receipt", value);
    }
    response
}

fn api_error(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(json!({"error":message, "correlation_id":"unknown"})),
    )
        .into_response()
}

fn is_verifier_business_rejection(response: &VerifyResponse) -> bool {
    matches!(
        response.error_code.as_deref().unwrap_or(""),
        "chain_id_mismatch"
            | "nonce_already_used"
            | "timestamp_expired"
            | "timestamp_future"
            | "timestamp_missing"
            | "invalid_signature"
    )
}

fn make_receipt(
    config: &Config,
    context: &PaymentContext,
    payer: &str,
    request: &[u8],
    response: &[u8],
) -> Result<SignedReceipt, String> {
    let mut id_bytes = [0u8; 6];
    rand::thread_rng().fill_bytes(&mut id_bytes);
    let receipt = Receipt {
        id: format!("rcpt_{}", hex::encode(id_bytes)),
        version: "1.0".into(),
        timestamp: rfc3339_now(),
        payment: PaymentDetails {
            payer: payer.to_string(),
            recipient: context.recipient.clone(),
            amount: context.amount.clone(),
            token: context.token.clone(),
            chain_id: context.chain_id,
            nonce: context.nonce.clone(),
        },
        service: ServiceDetails {
            endpoint: ENDPOINT.into(),
            request_hash: hash_data(request),
            response_hash: hash_data(response),
        },
    };
    let receipt_json = json_bytes_go(&receipt)?;
    let digest = Keccak256::digest(receipt_json);
    let key_bytes = hex::decode(&config.private_key).map_err(|e| e.to_string())?;
    let signing_key = SigningKey::from_slice(&key_bytes).map_err(|e| e.to_string())?;
    let (signature, recovery_id) = signing_key
        .sign_prehash_recoverable(&digest)
        .map_err(|e| e.to_string())?;
    let mut signature_bytes = signature.to_bytes().to_vec();
    signature_bytes.push(recovery_id.to_byte());
    let public_key_bytes = signing_key
        .verifying_key()
        .to_encoded_point(false)
        .to_bytes();
    Ok(SignedReceipt {
        receipt,
        signature: format!("0x{}", hex::encode(signature_bytes)),
        server_public_key: format!("0x{}", hex::encode(public_key_bytes)),
    })
}

fn hash_data(data: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(data)))
}

// encoding/json HTML-escapes &, <, >, U+2028, and U+2029. Receipt signatures are
// keccak256 of those bytes, so this preimage must match gateway/receipt.go.
fn json_bytes_go<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    let raw = serde_json::to_vec(value).map_err(|err| err.to_string())?;
    Ok(escape_json_like_go(&raw))
}

fn escape_json_like_go(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut in_string = false;
    let mut index = 0;
    while index < input.len() {
        let byte = input[index];
        if !in_string {
            if byte == b'"' {
                in_string = true;
            }
            out.push(byte);
            index += 1;
            continue;
        }
        if byte == b'\\' {
            out.push(byte);
            index += 1;
            if index < input.len() {
                out.push(input[index]);
                index += 1;
            }
            continue;
        }
        if byte == b'"' {
            in_string = false;
            out.push(byte);
            index += 1;
            continue;
        }
        if matches!(byte, b'&' | b'<' | b'>') {
            out.extend_from_slice(format!("\\u00{byte:02x}").as_bytes());
            index += 1;
            continue;
        }
        if byte == 0xE2
            && index + 2 < input.len()
            && input[index + 1] == 0x80
            && matches!(input[index + 2], 0xA8 | 0xA9)
        {
            let escaped = if input[index + 2] == 0xA8 {
                "\\u2028"
            } else {
                "\\u2029"
            };
            out.extend_from_slice(escaped.as_bytes());
            index += 3;
            continue;
        }
        out.push(byte);
        index += 1;
    }
    out
}

fn uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex::encode(bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

fn rfc3339_now() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    rfc3339_at(now.as_secs(), now.subsec_nanos())
}

fn rfc3339_at(secs: u64, nanos: u32) -> String {
    let days = (secs / 86_400) as i64;
    let seconds = secs % 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    let hour = seconds / 3_600;
    let minute = (seconds % 3_600) / 60;
    let second = seconds % 60;
    let mut result = format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}");
    if nanos != 0 {
        let fraction = format!("{nanos:09}");
        result.push('.');
        result.push_str(fraction.trim_end_matches('0'));
    }
    result.push('Z');
    result
}

fn app(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route(ENDPOINT, post(summarize))
        .with_state(state)
}

#[tokio::main]
async fn main() {
    let config = Config::from_env().unwrap_or_else(|error| {
        eprintln!("configuration error: {error}");
        std::process::exit(1);
    });
    let port = env::var("PORT")
        .unwrap_or_else(|_| "3000".into())
        .parse::<u16>()
        .unwrap_or_else(|_| {
            eprintln!("PORT must be a valid port number");
            std::process::exit(1);
        });
    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("build HTTP client");
    let upstream = Arc::new(HttpUpstream {
        client,
        config: config.clone(),
    });
    let state = AppState { config, upstream };
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .expect("bind listener");
    axum::serve(listener, app(state))
        .await
        .expect("serve gateway");
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use std::sync::Mutex;
    use tower::ServiceExt;

    struct StubVerifier {
        response: VerifyResponse,
        calls: std::sync::atomic::AtomicUsize,
        last_context: Mutex<Option<PaymentContext>>,
        last_signature: Mutex<Option<String>>,
        last_body: Mutex<Option<Vec<u8>>>,
    }
    struct StubOllama {
        result: String,
        calls: std::sync::atomic::AtomicUsize,
        last_prompt: Mutex<Option<String>>,
        last_model: Mutex<Option<String>>,
    }
    struct StubUpstream {
        verifier: StubVerifier,
        ollama: StubOllama,
        fail_verify: std::sync::atomic::AtomicBool,
    }

    #[async_trait::async_trait]
    impl Upstream for StubUpstream {
        async fn verify(
            &self,
            context: &PaymentContext,
            signature: &str,
        ) -> Result<VerifyResponse, ()> {
            self.verifier
                .calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            *self.verifier.last_context.lock().unwrap() = Some(context.clone());
            *self.verifier.last_signature.lock().unwrap() = Some(signature.to_string());
            *self.verifier.last_body.lock().unwrap() =
                Some(verify_request_json(context, signature).map_err(|_| ())?);
            if self.fail_verify.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(());
            }
            Ok(VerifyResponse {
                is_valid: self.verifier.response.is_valid,
                recovered_address: self.verifier.response.recovered_address.clone(),
                error: self.verifier.response.error.clone(),
                error_code: self.verifier.response.error_code.clone(),
            })
        }
        async fn summarize(&self, model: &str, prompt: &str) -> Result<String, ()> {
            self.ollama
                .calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            *self.ollama.last_prompt.lock().unwrap() = Some(prompt.into());
            *self.ollama.last_model.lock().unwrap() = Some(model.into());
            Ok(self.ollama.result.clone())
        }
    }

    fn test_config(verifier_url: String, ollama_url: String) -> Config {
        Config {
            verifier_url,
            ollama_url,
            ollama_model: "llama2".into(),
            private_key: DEFAULT_KEY.into(),
            recipient: checksum_address(TEST_RECIPIENT).unwrap(),
            amount: "0.001".into(),
            chain_id: 84532,
            verifier_timeout: Duration::from_millis(200),
            model_timeout: Duration::from_millis(200),
        }
    }
    fn stub_upstream(is_valid: bool) -> Arc<StubUpstream> {
        Arc::new(StubUpstream {
            verifier: StubVerifier {
                response: VerifyResponse {
                    is_valid,
                    recovered_address: if is_valid { Some("0xabc".into()) } else { None },
                    error: Some("invalid".into()),
                    error_code: if is_valid {
                        None
                    } else {
                        Some("invalid_signature".into())
                    },
                },
                calls: std::sync::atomic::AtomicUsize::new(0),
                last_context: Mutex::new(None),
                last_signature: Mutex::new(None),
                last_body: Mutex::new(None),
            },
            fail_verify: std::sync::atomic::AtomicBool::new(false),
            ollama: StubOllama {
                result: "summary".into(),
                calls: std::sync::atomic::AtomicUsize::new(0),
                last_prompt: Mutex::new(None),
                last_model: Mutex::new(None),
            },
        })
    }
    fn test_state(config: Config, upstream: Arc<dyn Upstream>) -> AppState {
        AppState { config, upstream }
    }
    #[test]
    fn verifier_null_fields_deserialize() {
        let parsed: VerifyResponse =
            serde_json::from_str(r#"{"is_valid":true,"recovered_address":"0xabc","error":null}"#)
                .unwrap();
        assert!(parsed.is_valid);
        assert_eq!(parsed.recovered_address.as_deref(), Some("0xabc"));
        assert!(parsed.error.is_none());
        assert!(parsed.error_code.is_none());
    }

    #[tokio::test]
    async fn healthz_has_service_status_and_unix_timestamp() {
        let response = app(test_state(
            test_config("http://localhost".into(), "http://localhost".into()),
            stub_upstream(true),
        ))
        .oneshot(
            Request::builder()
                .uri("/healthz")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["status"], "ok");
        assert_eq!(value["service"], "gateway");
        assert!(value["timestamp"].as_u64().unwrap() > 0);
    }
    #[tokio::test]
    async fn missing_payment_headers_returns_complete_challenge() {
        let response = app(test_state(
            test_config("http://localhost".into(), "http://localhost".into()),
            stub_upstream(true),
        ))
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(ENDPOINT)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"text":"hello"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::PAYMENT_REQUIRED);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["error"], "Payment Required");
        assert_eq!(value["message"], "Please sign the payment context");
        for field in [
            "recipient",
            "token",
            "amount",
            "nonce",
            "chainId",
            "timestamp",
        ] {
            assert!(!value["paymentContext"][field].is_null(), "missing {field}");
        }
        assert_eq!(value["paymentContext"]["token"], "USDC");
        assert_eq!(value["paymentContext"]["amount"], "0.001");
        assert_eq!(value["paymentContext"]["chainId"], 84532);
    }
    #[tokio::test]
    async fn paid_success_verifies_calls_ollama_and_returns_signed_receipt() {
        let upstream = stub_upstream(true);
        let state = test_state(
            test_config(
                "http://verifier.invalid".into(),
                "http://ollama.invalid".into(),
            ),
            upstream.clone(),
        );
        let app = app(state);
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(ENDPOINT)
                    .header("X-402-Signature", "0xsignature")
                    .header("X-402-Nonce", "nonce-1")
                    .header("X-402-Timestamp", "1700000000")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"text":"hello"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let encoded = response
            .headers()
            .get("X-402-Receipt")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["result"],
            "summary"
        );
        let signed: SignedReceipt =
            serde_json::from_slice(&STANDARD.decode(encoded).unwrap()).unwrap();
        assert!(signed.receipt.id.starts_with("rcpt_"));
        assert_eq!(signed.receipt.version, "1.0");
        assert_eq!(signed.receipt.payment.payer, "0xabc");
        assert_eq!(signed.receipt.payment.nonce, "nonce-1");
        let context = upstream
            .verifier
            .last_context
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(context.recipient, checksum_address(TEST_RECIPIENT).unwrap());
        assert_eq!(context.token, "USDC");
        assert_eq!(context.amount, "0.001");
        assert_eq!(context.chain_id, 84532);
        assert_eq!(context.timestamp, 1700000000);
        assert_eq!(
            upstream.verifier.last_signature.lock().unwrap().as_deref(),
            Some("0xsignature")
        );
        assert_eq!(
            upstream
                .ollama
                .calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert_eq!(
            upstream.ollama.last_prompt.lock().unwrap().as_deref(),
            Some("Summarize this text in 2 sentences: hello")
        );
        assert_eq!(
            upstream.ollama.last_model.lock().unwrap().as_deref(),
            Some("llama2")
        );
        assert_eq!(
            signed.receipt.service.request_hash,
            hash_data(br#"{"text":"hello"}"#)
        );
        assert_eq!(
            signed.receipt.service.response_hash,
            hash_data(br#"{"result":"summary"}"#)
        );
        let sig = hex::decode(signed.signature.trim_start_matches("0x")).unwrap();
        assert_eq!(sig.len(), 65);
        let pubkey = hex::decode(signed.server_public_key.trim_start_matches("0x")).unwrap();
        assert_eq!(pubkey.len(), 65);
        assert_eq!(pubkey[0], 0x04);
        let verifying_key = k256::ecdsa::VerifyingKey::from_sec1_bytes(&pubkey).unwrap();
        let digest = Keccak256::digest(json_bytes_go(&signed.receipt).unwrap());
        let signature = Signature::from_slice(&sig[..64]).unwrap();
        let recovery_id = RecoveryId::try_from(sig[64]).unwrap();
        let recovered =
            k256::ecdsa::VerifyingKey::recover_from_prehash(&digest, &signature, recovery_id)
                .unwrap();
        assert_eq!(recovered, verifying_key);
    }
    #[tokio::test]
    async fn invalid_signature_never_calls_model() {
        let upstream = stub_upstream(false);
        let response = app(test_state(
            test_config(
                "http://verifier.invalid".into(),
                "http://ollama.invalid".into(),
            ),
            upstream.clone(),
        ))
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(ENDPOINT)
                .header("X-402-Signature", "bad")
                .header("X-402-Nonce", "nonce-1")
                .header("X-402-Timestamp", "1700000000")
                .body(Body::from(r#"{"text":"hello"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            upstream
                .ollama
                .calls
                .load(std::sync::atomic::Ordering::SeqCst),
            0
        );
    }
    #[tokio::test]
    async fn empty_text_is_400_and_does_not_call_model() {
        let upstream = stub_upstream(true);
        let response = app(test_state(
            test_config("http://localhost".into(), "http://localhost".into()),
            upstream.clone(),
        ))
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/ai/summarize")
                .header("content-type", "application/json")
                .header("X-402-Signature", "0xsignature")
                .header("X-402-Nonce", "nonce-empty")
                .header("X-402-Timestamp", "1700000000")
                .body(Body::from(r#"{"text":""}"#))
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            upstream
                .ollama
                .calls
                .load(std::sync::atomic::Ordering::SeqCst),
            0
        );
    }

    #[tokio::test]
    async fn malformed_json_is_400_after_a_valid_payment() {
        let upstream = stub_upstream(true);
        let response = app(test_state(
            test_config("http://localhost".into(), "http://localhost".into()),
            upstream.clone(),
        ))
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/ai/summarize")
                .header("content-type", "application/json")
                .header("X-402-Signature", "0xsignature")
                .header("X-402-Nonce", "nonce-bad-json")
                .header("X-402-Timestamp", "1700000000")
                .body(Body::from("{"))
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            upstream
                .ollama
                .calls
                .load(std::sync::atomic::Ordering::SeqCst),
            0
        );
    }

    #[tokio::test]
    async fn verifier_outage_is_502_and_does_not_call_model() {
        let upstream = stub_upstream(true);
        upstream
            .fail_verify
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let response = app(test_state(
            test_config("http://localhost".into(), "http://localhost".into()),
            upstream.clone(),
        ))
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/ai/summarize")
                .header("content-type", "application/json")
                .header("X-402-Signature", "0xsignature")
                .header("X-402-Nonce", "nonce-down")
                .header("X-402-Timestamp", "1700000000")
                .body(Body::from(r#"{"text":"hello"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(
            upstream
                .ollama
                .calls
                .load(std::sync::atomic::Ordering::SeqCst),
            0
        );
    }

    #[tokio::test]
    async fn zero_timestamp_is_400_without_verifier_call() {
        let upstream = stub_upstream(true);
        let response = app(test_state(
            test_config("http://localhost".into(), "http://localhost".into()),
            upstream.clone(),
        ))
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/ai/summarize")
                .header("X-402-Signature", "signed")
                .header("X-402-Nonce", "nonce-1")
                .header("X-402-Timestamp", "0")
                .body(Body::from(r#"{"text":"hello"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            upstream
                .verifier
                .calls
                .load(std::sync::atomic::Ordering::SeqCst),
            0
        );
    }

    #[tokio::test]
    async fn missing_timestamp_returns_400_without_verifier_call() {
        let upstream = stub_upstream(true);
        let response = app(test_state(
            test_config(
                "http://verifier.invalid".into(),
                "http://ollama.invalid".into(),
            ),
            upstream.clone(),
        ))
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(ENDPOINT)
                .header("X-402-Signature", "signed")
                .header("X-402-Nonce", "nonce-1")
                .body(Body::from(r#"{"text":"hello"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            upstream
                .verifier
                .calls
                .load(std::sync::atomic::Ordering::SeqCst),
            0
        );
    }

    fn sample_receipt() -> Receipt {
        Receipt {
            id: "rcpt_abc123def456".into(),
            version: "1.0".into(),
            timestamp: "2024-01-15T10:30:00Z".into(),
            payment: PaymentDetails {
                payer: "0x742d35Cc6634C0532925a3b844Bc9e7595f8fE21".into(),
                recipient: "0x2cAF48b4BA1C58721a85dFADa5aC01C2DFa62219".into(),
                amount: "0.001".into(),
                token: "USDC".into(),
                chain_id: 84532,
                nonce: "test-nonce".into(),
            },
            service: ServiceDetails {
                endpoint: "/api/ai/summarize".into(),
                request_hash:
                    "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into(),
                response_hash: "sha256:abc".into(),
            },
        }
    }

    #[test]
    fn receipt_json_and_signature_match_go_sign_receipt() {
        const GO_JSON: &str = r#"{"id":"rcpt_abc123def456","version":"1.0","timestamp":"2024-01-15T10:30:00Z","payment":{"payer":"0x742d35Cc6634C0532925a3b844Bc9e7595f8fE21","recipient":"0x2cAF48b4BA1C58721a85dFADa5aC01C2DFa62219","amount":"0.001","token":"USDC","chainId":84532,"nonce":"test-nonce"},"service":{"endpoint":"/api/ai/summarize","request_hash":"sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855","response_hash":"sha256:abc"}}"#;
        let receipt_json = json_bytes_go(&sample_receipt()).unwrap();
        assert_eq!(receipt_json, GO_JSON.as_bytes());
        assert_eq!(
            hex::encode(Keccak256::digest(&receipt_json)),
            "38f178e1b095973738be52b762b438fd7046a532e49d7fd17acccd84d21b02a7"
        );

        let mut escaped = sample_receipt();
        escaped.payment.nonce = "a<b&c>\u{2028}\u{2029}".into();
        let escaped_json = json_bytes_go(&escaped).unwrap();
        assert_eq!(
            escaped_json,
            br#"{"id":"rcpt_abc123def456","version":"1.0","timestamp":"2024-01-15T10:30:00Z","payment":{"payer":"0x742d35Cc6634C0532925a3b844Bc9e7595f8fE21","recipient":"0x2cAF48b4BA1C58721a85dFADa5aC01C2DFa62219","amount":"0.001","token":"USDC","chainId":84532,"nonce":"a\u003cb\u0026c\u003e\u2028\u2029"},"service":{"endpoint":"/api/ai/summarize","request_hash":"sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855","response_hash":"sha256:abc"}}"#
        );
        assert_eq!(
            json_bytes_go(&json!({"result": "a<b&c>"})).unwrap(),
            br#"{"result":"a\u003cb\u0026c\u003e"}"#
        );

        let key = SigningKey::from_slice(&hex::decode(DEFAULT_KEY).unwrap()).unwrap();
        let digest = Keccak256::digest(&receipt_json);
        let (signature, recovery_id) = key.sign_prehash_recoverable(&digest).unwrap();
        let mut signature_bytes = signature.to_bytes().to_vec();
        signature_bytes.push(recovery_id.to_byte());
        assert_eq!(
            hex::encode(signature_bytes),
            "d7024a4558fe0d8918b7c5b313eea8134f6f4ad87952d62dbf2fe1fc7f47654d6deb2c290ecd3f3c337d5873e8b1eb0bd081e5c69e60789956336ed7554a760000"
        );
        assert_eq!(
            hex::encode(key.verifying_key().to_encoded_point(false).as_bytes()),
            "04b1fec78daf36275021f188db27c01aa639b9f298c7b891e7baccbbb93677aff69b6fa69dcb9e74550f1fe28e48eb4f845f2142b0a8c6a9237ff330b91bafa6cb"
        );
        assert_eq!(rfc3339_at(1_705_314_600, 0), "2024-01-15T10:30:00Z");
        assert_eq!(
            rfc3339_at(1_705_314_600, 120_000_000),
            "2024-01-15T10:30:00.12Z"
        );
        assert_eq!(
            rfc3339_at(1_705_314_600, 1),
            "2024-01-15T10:30:00.000000001Z"
        );
    }

    fn keccak(bytes: &[u8]) -> [u8; 32] {
        Keccak256::digest(bytes).into()
    }

    fn eip712_address(address: &str) -> [u8; 32] {
        let raw = hex::decode(address.trim_start_matches("0x")).unwrap();
        assert_eq!(raw.len(), 20, "{address}");
        let mut word = [0u8; 32];
        word[12..].copy_from_slice(&raw);
        word
    }

    fn eip712_u256(value: u64) -> [u8; 32] {
        let mut word = [0u8; 32];
        word[24..].copy_from_slice(&value.to_be_bytes());
        word
    }

    fn eip712_bytes32(value: &str) -> [u8; 32] {
        let raw = hex::decode(value.trim_start_matches("0x")).unwrap();
        raw.try_into().unwrap()
    }

    fn eip712_digest(
        domain_version: &str,
        chain_id: u64,
        struct_type: &str,
        fields: &[u8],
    ) -> [u8; 32] {
        let domain_type =
            "EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)";
        let mut domain = Vec::with_capacity(32 * 5);
        domain.extend(keccak(domain_type.as_bytes()));
        domain.extend(keccak(b"MicroAI Paygate"));
        domain.extend(keccak(domain_version.as_bytes()));
        domain.extend(eip712_u256(chain_id));
        domain.extend(eip712_address("0x0000000000000000000000000000000000000000"));
        let mut message = Vec::with_capacity(32 + fields.len());
        message.extend(keccak(struct_type.as_bytes()));
        message.extend_from_slice(fields);
        let mut digest = vec![0x19, 0x01];
        digest.extend(keccak(&domain));
        digest.extend(keccak(&message));
        keccak(&digest)
    }

    fn sign_digest_ethers(private_key_hex: &str, digest: &[u8]) -> String {
        let key =
            SigningKey::from_slice(&hex::decode(private_key_hex.trim_start_matches("0x")).unwrap())
                .unwrap();
        let (signature, recovery_id) = key.sign_prehash_recoverable(digest).unwrap();
        let mut bytes = signature.to_bytes().to_vec();
        bytes.push(recovery_id.to_byte() + 27);
        format!("0x{}", hex::encode(bytes))
    }

    fn sign_legacy_payment(
        private_key_hex: &str,
        recipient: &str,
        token: &str,
        amount: &str,
        nonce: &str,
        timestamp: u64,
        chain_id: u64,
    ) -> String {
        let mut fields = Vec::with_capacity(32 * 5);
        fields.extend(eip712_address(recipient));
        fields.extend(keccak(token.as_bytes()));
        fields.extend(keccak(amount.as_bytes()));
        fields.extend(keccak(nonce.as_bytes()));
        fields.extend(eip712_u256(timestamp));
        let digest = eip712_digest(
            "1",
            chain_id,
            "Payment(address recipient,string token,string amount,string nonce,uint256 timestamp)",
            &fields,
        );
        sign_digest_ethers(private_key_hex, &digest)
    }

    #[test]
    fn legacy_and_v2_eip712_match_the_verifier_fixture() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/payment-authorization-v2.json"
        ))
        .unwrap();
        let context = &fixture["context"];
        let mut fields = Vec::new();
        fields.extend(eip712_address(fixture["payer"].as_str().unwrap()));
        fields.extend(eip712_address(context["recipient"].as_str().unwrap()));
        for name in ["token", "amount", "nonce"] {
            fields.extend(keccak(context[name].as_str().unwrap().as_bytes()));
        }
        fields.extend(eip712_u256(context["timestamp"].as_u64().unwrap()));
        for name in ["audience", "method", "resource", "contentType"] {
            fields.extend(keccak(context[name].as_str().unwrap().as_bytes()));
        }
        fields.extend(eip712_bytes32(context["requestHash"].as_str().unwrap()));
        let digest = eip712_digest(
            "2",
            context["chainId"].as_u64().unwrap(),
            "PaymentAuthorization(address payer,address recipient,string token,string amount,string nonce,uint256 timestamp,string audience,string method,string resource,string contentType,bytes32 requestHash)",
            &fields,
        );
        assert_eq!(
            format!("0x{}", hex::encode(digest)),
            fixture["expectedTypedDataDigest"].as_str().unwrap()
        );
        assert_eq!(
            sign_digest_ethers(
                "0123456789012345678901234567890123456789012345678901234567890123",
                &digest
            ),
            fixture["expectedSignature"].as_str().unwrap()
        );
    }

    #[tokio::test]
    async fn legacy_eip712_post_sends_numeric_chain_id_without_authorization_version() {
        let upstream = stub_upstream(true);
        let config = test_config(
            "http://verifier.invalid".into(),
            "http://ollama.invalid".into(),
        );
        let nonce = "legacy-nonce-1";
        let timestamp = 1_700_000_000u64;
        let signature = sign_legacy_payment(
            DEFAULT_KEY,
            &config.recipient,
            "USDC",
            &config.amount,
            nonce,
            timestamp,
            config.chain_id,
        );
        let response = app(test_state(config.clone(), upstream.clone()))
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(ENDPOINT)
                    .header("X-402-Signature", &signature)
                    .header("X-402-Nonce", nonce)
                    .header("X-402-Timestamp", timestamp.to_string())
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"text":"hello"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let raw = upstream
            .verifier
            .last_body
            .lock()
            .unwrap()
            .clone()
            .expect("verifier body");
        let raw_text = std::str::from_utf8(&raw).unwrap();
        let expected = format!(
            r#"{{"context":{{"recipient":"{}","token":"USDC","amount":"0.001","nonce":"{}","chainId":{},"timestamp":{}}},"signature":"{signature}"}}"#,
            config.recipient, nonce, config.chain_id, timestamp
        );
        assert_eq!(raw_text, expected);
        let value: Value = serde_json::from_slice(&raw).unwrap();
        assert!(value["context"]["chainId"].is_u64());
        assert_eq!(value["context"]["chainId"], config.chain_id);
        assert!(value["context"].get("authorizationVersion").is_none());
        assert!(value.get("authorizationVersion").is_none());
        assert!(value.get("payer").is_none());
        for field in [
            "audience",
            "method",
            "resource",
            "contentType",
            "requestHash",
        ] {
            assert!(value["context"].get(field).is_none(), "{field}");
        }
    }

    #[tokio::test]
    async fn stalled_verifier_and_model_return_before_the_deadline() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let _hold = socket;
                    std::future::pending::<()>().await;
                });
            }
        });
        let url = format!("http://{address}");
        let config = test_config(url.clone(), url);
        let upstream = HttpUpstream {
            client: reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap(),
            config: config.clone(),
        };
        let context = PaymentContext {
            recipient: config.recipient.clone(),
            token: "USDC".into(),
            amount: config.amount.clone(),
            nonce: "stall-nonce".into(),
            chain_id: config.chain_id,
            timestamp: 1_700_000_000,
        };
        let started = std::time::Instant::now();
        assert!(upstream.verify(&context, "0xsig").await.is_err());
        assert!(upstream.summarize("bench-stub", "prompt").await.is_err());
        assert!(started.elapsed() < Duration::from_secs(2));

        let response = app(test_state(config, Arc::new(upstream)))
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/ai/summarize")
                    .header("content-type", "application/json")
                    .header("X-402-Signature", "0xsig")
                    .header("X-402-Nonce", "stall-nonce")
                    .header("X-402-Timestamp", "1700000000")
                    .body(Body::from(r#"{"text":"hello"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    }
}
