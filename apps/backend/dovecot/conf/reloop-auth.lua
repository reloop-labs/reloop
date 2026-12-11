-- IMAP / ManageSieve login: the username is the mailbox address and the
-- password is a Reloop API key. The domain service's /v1/imap-auth decides:
-- the key must be live, belong to the mailbox's organization, and its address
-- scope must include the mailbox. Dovecot caches successes for a minute
-- (auth_cache_ttl), so a revoked key stops working within a minute.

-- Matches packages/auth/src/apikey/helpers.ts (API_KEY_MAX_LENGTH).
local MAX_KEY_LENGTH = 128
local MIN_KEY_LENGTH = 16

local auth_url
local internal_secret
local http_client

local function json_string(s)
  return '"' .. s:gsub('[%c"\\]', function(c)
    return string.format("\\u%04x", c:byte())
  end) .. '"'
end

function script_init()
  local base = os.getenv("RELOOP_AUTH_URL")
  if base == nil or base == "" then
    error("RELOOP_AUTH_URL is not set")
  end
  auth_url = base:gsub("/+$", "") .. "/v1/imap-auth"
  internal_secret = os.getenv("RELOOP_INTERNAL_SECRET") or ""
  return 0
end

-- Created on first use: the client needs the worker's I/O loop, which does
-- not exist yet during script_init.
local function client()
  if http_client == nil then
    http_client = dovecot.http.client({
      request_timeout = "10s",
      request_max_attempts = 2,
      user_agent = "ReloopDovecot/1.0",
    })
  end
  return http_client
end

-- Enables Dovecot's auth cache for this passdb. Entries are per mailbox and
-- hold a hash of the key that worked, so another key is checked again.
function auth_passdb_get_cache_key()
  return "%{user}"
end

function auth_password_verify(req, password)
  local result = dovecot.auth
  -- Cheap local rejects, so guessing non-keys never reaches the API.
  if
    type(password) ~= "string"
    or #password < MIN_KEY_LENGTH
    or #password > MAX_KEY_LENGTH
    or password:sub(1, 3) ~= "rl_"
    or password:find("[%s%c]")
  then
    return result.PASSDB_RESULT_PASSWORD_MISMATCH, "invalid credentials"
  end

  local request = client():request({ url = auth_url, method = "POST" })
  request:add_header("Content-Type", "application/json")
  request:add_header("x-api-key", password)
  if internal_secret ~= "" then
    request:add_header("x-internal-secret", internal_secret)
  end
  request:set_payload('{"email":' .. json_string(req.user) .. "}")

  local response = request:submit()
  local status = response:status()
  if status == 200 then
    return result.PASSDB_RESULT_OK, {}
  end
  if status == 401 or status == 403 then
    return result.PASSDB_RESULT_PASSWORD_MISMATCH, "invalid credentials"
  end
  -- Domain service down or erroring: a temporary failure, so mail apps retry
  -- instead of asking the user for a new password.
  req:log_warning("imap-auth returned HTTP " .. tostring(status))
  return result.PASSDB_RESULT_INTERNAL_FAILURE, "auth service unavailable"
end
