import assert from "node:assert/strict";
import test from "node:test";
import {
  applyCurlAuthToDraft,
  parseCurlAuthImport,
} from "../src/utils/curl-auth-import.ts";
import type { ProviderInput } from "../src/stores/provider-types.ts";

function emptyDraft(protocol: ProviderInput["identity"]["protocol"]): ProviderInput {
  return {
    identity: {
      name: "",
      remark: "",
      baseUrl: "",
      backupUrls: [],
      protocol,
    },
    auth: {
      mode: protocol === "api" ? "apiKey" : "password",
      apiUser: "",
      apiKey: "",
      apiKeyTokenId: "",
      apiKeyOptions: [],
      accessToken: "",
      refreshToken: "",
      accessTokenExpiresAt: null,
      sessionCookie: "",
      loginUsername: "",
      loginPassword: "",
      newApiSession: null,
      browserBinding: null,
    },
  } as unknown as ProviderInput;
}

test("parseCurlAuthImport parses Chrome/Dia/Arc/Safari bash cURL with cookie and New-Api-User", () => {
  const sample = `curl 'https://relay.example.com/api/user/self' \\
    -H 'accept: application/json' \\
    -b 'session=MTc2FixtureCookieValue; theme=dark' \\
    -H 'new-api-user: 1024'`;
  const parsed = parseCurlAuthImport(sample);
  assert.ok(parsed);
  assert.equal(parsed.baseUrl, "https://relay.example.com");
  assert.equal(parsed.cookie, "session=MTc2FixtureCookieValue; theme=dark");
  assert.equal(parsed.apiUser, "1024");
  assert.equal(parsed.bearerToken, "");

  const draft = emptyDraft("newApi");
  const result = applyCurlAuthToDraft(draft, parsed, ["password", "session", "accessToken", "apiKey"]);
  assert.equal(result.mode, "session");
  assert.equal(draft.identity.baseUrl, "https://relay.example.com");
  assert.equal(draft.auth.mode, "session");
  assert.equal(draft.auth.sessionCookie, "session=MTc2FixtureCookieValue; theme=dark");
  assert.equal(draft.auth.apiUser, "1024");
  assert.deepEqual(result.appliedFields, ["站点地址", "Cookie", "用户 ID"]);
});

test("parseCurlAuthImport parses Windows cmd caret-escaped cURL and Sub2API Bearer JWT", () => {
  const sample = `curl ^"https://sub2.example.com/api/v1/auth/me^" ^
    -H ^"authorization: Bearer eyJhbGciOiJIUzI1NiJ9.fixture.sig^"`;
  const parsed = parseCurlAuthImport(sample);
  assert.ok(parsed);
  assert.equal(parsed.baseUrl, "https://sub2.example.com");
  assert.equal(parsed.bearerToken, "eyJhbGciOiJIUzI1NiJ9.fixture.sig");

  const draft = emptyDraft("sub2Api");
  draft.identity.baseUrl = "https://existing.example.com";
  const result = applyCurlAuthToDraft(draft, parsed, ["password", "accessToken", "apiKey"]);
  assert.equal(result.mode, "accessToken");
  // Existing baseUrl is preserved instead of overwritten.
  assert.equal(draft.identity.baseUrl, "https://existing.example.com");
  assert.equal(draft.auth.accessToken, "eyJhbGciOiJIUzI1NiJ9.fixture.sig");
  assert.deepEqual(result.appliedFields, ["访问令牌"]);
});

test("parseCurlAuthImport parses Copy as fetch and generic sk- API Key", () => {
  const sample = `fetch("https://api.example.com/v1/models", {
    "headers": {
      "authorization": "Bearer sk-fixture-12345"
    },
    "method": "GET"
  });`;
  const parsed = parseCurlAuthImport(sample);
  assert.ok(parsed);
  assert.equal(parsed.baseUrl, "https://api.example.com");
  assert.equal(parsed.bearerToken, "sk-fixture-12345");

  const draft = emptyDraft("api");
  const result = applyCurlAuthToDraft(draft, parsed, ["apiKey"]);
  assert.equal(result.mode, "apiKey");
  assert.equal(draft.auth.apiKey, "sk-fixture-12345");
});

test("parseCurlAuthImport returns null when no credentials are present", () => {
  assert.equal(parseCurlAuthImport("curl 'https://example.com/' -H 'accept: */*'"), null);
  assert.equal(parseCurlAuthImport("not a curl command"), null);
});
