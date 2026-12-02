import { describe, expect, it } from "vitest";
import { PoolsClient } from "./poolsClient";

describe("PoolsClient", () => {
  it("dispatches list, detectLocal, importSubscriptions, and account lifecycle requests", async () => {
    const calls: Array<{ path: string; init?: RequestInit }> = [];
    const request = async <T,>(path: string, init?: RequestInit): Promise<T> => {
      calls.push({ path, init });
      return {} as T;
    };
    const client = new PoolsClient(request);

    await client.list();
    await client.detectLocal();
    await client.importSubscriptions({
      source: "cc",
      payload: '{"claudeAiOauth":{"accessToken":"sk-ant-oat01-demo"}}',
    });
    await client.importSubscriptions({
      source: "codex",
      from_host_cli: true,
    });
    await client.importSubscriptions({
      source: "openai_compatible",
      provider: "openai",
      upstream_base_url: "https://relay.example.com/v1",
      api_key: "sk-demo",
      auth_mode: "bearer",
    });
    await client.reorderAccounts("pool/1", ["acc_2", "acc_1"]);
    await client.switchAway("pool/1", "acc/2");
    await client.resetAccount("pool/1", "acc/2");
    await client.deleteAccount("pool/1", "acc/2");

    expect(calls.map((c) => `${c.init?.method ?? "GET"} ${c.path}`)).toEqual([
      "GET /pools",
      "GET /pools/detect-local",
      "POST /pools/import",
      "POST /pools/import",
      "POST /pools/import",
      "PUT /pools/pool%2F1/order",
      "POST /pools/pool%2F1/accounts/acc%2F2/switch-away",
      "POST /pools/pool%2F1/accounts/acc%2F2/reset",
      "DELETE /pools/pool%2F1/accounts/acc%2F2",
    ]);

    expect(JSON.parse(String(calls[2].init?.body))).toMatchObject({
      source: "cc",
    });
    expect(JSON.parse(String(calls[4].init?.body))).toMatchObject({
      source: "openai_compatible",
      upstream_base_url: "https://relay.example.com/v1",
      auth_mode: "bearer",
    });
    expect(JSON.parse(String(calls[5].init?.body))).toEqual({
      account_ids: ["acc_2", "acc_1"],
    });
  });
});
