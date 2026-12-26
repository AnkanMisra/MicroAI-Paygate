import { describe, it, expect } from "bun:test";
import { MOCK_SUMMARY } from "./mock-upstream";
import { ethers } from "ethers";

const GATEWAY_URL = "http://127.0.0.1:3000";
const OFFLINE = process.env.PAYGATE_E2E_OFFLINE === "1";

// Mock wallet for testing
const PRIVATE_KEY = "0x0123456789012345678901234567890123456789012345678901234567890123";
const wallet = new ethers.Wallet(PRIVATE_KEY);

async function signPaymentContext(paymentContext: any) {
  const domain = {
    name: "MicroAI Paygate",
    version: "1",
    chainId: paymentContext.chainId,
    verifyingContract: ethers.ZeroAddress,
  };

  const types = {
    Payment: [
      { name: "recipient", type: "address" },
      { name: "token", type: "string" },
      { name: "amount", type: "string" },
      { name: "nonce", type: "string" },
      { name: "timestamp", type: "uint256" },
    ],
  };

  return wallet.signTypedData(domain, types, {
    recipient: paymentContext.recipient,
    token: paymentContext.token,
    amount: paymentContext.amount,
    nonce: paymentContext.nonce,
    timestamp: paymentContext.timestamp,
  });
}

describe("MicroAI Paygate E2E Flow", () => {
  it.skipIf(!OFFLINE)("reports the local provider and verifier ready", async () => {
    const res = await fetch(`${GATEWAY_URL}/readyz`);
    expect(res.status).toBe(200);
    const data = await res.json() as { ready: boolean; checks: { ai_provider: { provider: string; status: string }; verifier: string; redis: string } };
    expect(data.ready).toBe(true);
    expect(data.checks.ai_provider).toEqual({ provider: "openrouter", status: "ok" });
    expect(data.checks.verifier).toBe("ok");
    expect(data.checks.redis).toBe("disabled");
  });

  it("should return 402 Payment Required initially", async () => {
    const res = await fetch(`${GATEWAY_URL}/api/ai/summarize`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ text: "Hello world" }),
    });

    expect(res.status).toBe(402);
    const data = await res.json() as any;
    expect(data.error).toBe("Payment Required");
    expect(data.paymentContext).toBeDefined();
    expect(data.paymentContext.nonce).toBeDefined();
  });

  it("should accept a valid signature and return result", async () => {
    const requestBody = JSON.stringify({ text: "This is a test text to summarize." });
    // 1. Get Nonce
    const initRes = await fetch(`${GATEWAY_URL}/api/ai/summarize`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: requestBody,
    });
    expect(initRes.status).toBe(402);
    const initData = await initRes.json() as any;
    const { paymentContext } = initData;

    // 2. Sign Data
    const signature = await signPaymentContext(paymentContext);

    // 3. Send Signed Request
    const res = await fetch(`${GATEWAY_URL}/api/ai/summarize`, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "X-402-Signature": signature,
        "X-402-Nonce": paymentContext.nonce,
        "X-402-Timestamp": paymentContext.timestamp.toString(),
      },
      body: requestBody,
    });

    // Only optional live runs may accept a sanitized upstream failure.
    // The deterministic offline run must return a successful result and receipt.
    if (!OFFLINE && (res.status === 502 || res.status === 504)) {
      const data = await res.json() as { error: string };
      expect(data.error).toBe(res.status === 502 ? "upstream_unavailable" : "upstream_timeout");
      return;
    }

    expect(res.status).toBe(200);
    const responseBody = await res.text();
    const data = JSON.parse(responseBody) as { result: string };
    expect(typeof data.result).toBe("string");
    if (OFFLINE) expect(data.result).toBe(MOCK_SUMMARY);
    const receiptHeader = res.headers.get("X-402-Receipt");
    expect(receiptHeader).toBeTruthy();
    const signed = JSON.parse(atob(receiptHeader!));
    expect(signed.receipt.payment.nonce).toBe(paymentContext.nonce);
    expect(signed.receipt.service.request_hash).toBe(`sha256:${ethers.sha256(ethers.toUtf8Bytes(requestBody)).slice(2)}`);
    expect(signed.receipt.service.response_hash).toBe(`sha256:${ethers.sha256(ethers.toUtf8Bytes(responseBody)).slice(2)}`);
    const lookup = await fetch(`${GATEWAY_URL}/api/receipts/${signed.receipt.id}`);
    expect(lookup.status).toBe(200);
    const stored = await lookup.json() as { receipt: unknown; signature: string; server_public_key: string };
    expect(stored.receipt).toEqual(signed.receipt);
    expect(stored.signature).toBe(signed.signature);
    expect(stored.server_public_key).toBe(signed.server_public_key);
  }, 30000);

  it("should reject replayed signed payment context", async () => {
    const body = JSON.stringify({ text: "Replay protection test text." });
    const initRes = await fetch(`${GATEWAY_URL}/api/ai/summarize`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body,
    });
    expect(initRes.status).toBe(402);
    const initData = await initRes.json() as any;
    const { paymentContext } = initData;
    const signature = await signPaymentContext(paymentContext);
    const headers = {
      "Content-Type": "application/json",
      "X-402-Signature": signature,
      "X-402-Nonce": paymentContext.nonce,
      "X-402-Timestamp": paymentContext.timestamp.toString(),
    };

    const first = await fetch(`${GATEWAY_URL}/api/ai/summarize`, {
      method: "POST",
      headers,
      body,
    });

    if (OFFLINE) {
      expect(first.status).toBe(200);
    } else if (first.status === 504) {
      const text = await first.text();
      if (!text.includes("upstream_timeout")) {
        throw new Error(`expected upstream_timeout for 504, got ${text}`);
      }
    } else if (first.status === 502) {
      const data = await first.json() as { error: string };
      expect(data.error).toBe("upstream_unavailable");
    } else if (first.status !== 200) {
      throw new Error(`expected first signed request to pass verification, got ${first.status}: ${await first.text()}`);
    }

    const second = await fetch(`${GATEWAY_URL}/api/ai/summarize`, {
      method: "POST",
      headers,
      body,
    });

    expect(second.status).toBe(409);
    const data = await second.json() as any;
    expect(data.error).toBe("nonce_already_used");
  }, 30000);
});
