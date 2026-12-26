// Test-only OpenRouter-compatible server. It never contacts an external service.
export const MOCK_SUMMARY = "This is a deterministic test summary.";

if (import.meta.main) {
  Bun.serve({
    hostname: "127.0.0.1",
    port: 38080,
    async fetch(request) {
      const path = new URL(request.url).pathname;
      if (request.method === "GET" && path === "/api/v1/models") {
        return Response.json({ data: [{ id: "offline-test-model" }] });
      }
      if (request.method === "POST" && path === "/api/v1/chat/completions") {
        if (request.headers.get("Authorization") !== "Bearer offline-test-key") {
          return new Response("Unauthorized", { status: 401 });
        }
        const body = await request.json() as { model?: string; messages?: unknown[] };
        if (body.model !== "offline-test-model" || !body.messages?.length) {
          return Response.json({ error: "Invalid test request" }, { status: 400 });
        }
        return Response.json({ choices: [{ message: { content: MOCK_SUMMARY } }] });
      }
      return new Response("Not found", { status: 404 });
    },
  });
}
