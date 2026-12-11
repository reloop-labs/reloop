-- Mail events (push_notification Lua driver): every change to a mailbox, from
-- a mail app, LMTP delivery or the inbox service, is POSTed as one JSON batch
-- per transaction to the inbox service, which fans it out to the dashboard
-- (websockets), webhooks and automations.
--
-- Best effort: a failed POST is logged and dropped, never blocks the mail
-- operation. The inbox service catches up on missed new mail by itself.

local events_url = os.getenv("RELOOP_EVENTS_URL") or ""
local internal_secret = os.getenv("RELOOP_INTERNAL_SECRET") or ""
local http_client

local function client()
  if http_client == nil then
    http_client = dovecot.http.client({
      request_timeout = "3s",
      request_max_attempts = 1,
      user_agent = "ReloopDovecot/1.0",
    })
  end
  return http_client
end

-- Minimal JSON encoder for the values Dovecot hands us: strings, numbers,
-- booleans and lists of strings.
local function encode(value)
  local kind = type(value)
  if kind == "string" then
    return '"' .. value:gsub('[%c"\\]', function(c)
      return string.format("\\u%04x", c:byte())
    end) .. '"'
  elseif kind == "number" then
    return string.format("%d", value)
  elseif kind == "boolean" then
    return value and "true" or "false"
  elseif kind == "table" then
    if #value > 0 or next(value) == nil then
      local items = {}
      for i, v in ipairs(value) do
        items[i] = encode(v)
      end
      return "[" .. table.concat(items, ",") .. "]"
    end
    local items = {}
    for k, v in pairs(value) do
      items[#items + 1] = encode(tostring(k)) .. ":" .. encode(v)
    end
    return "{" .. table.concat(items, ",") .. "}"
  end
  return "null"
end

local FIELDS = {
  "mailbox", "uid", "uid_validity", "message_id", "date", "tz", "from", "to",
  "subject", "snippet", "flags", "flags_old", "keywords", "keywords_old",
  "keywords_set", "keywords_clear", "old_mailbox",
}

local function record(ctx, kind, event)
  local item = { type = kind }
  for _, name in ipairs(FIELDS) do
    if event[name] ~= nil then
      item[name] = event[name]
    end
  end
  table.insert(ctx.events, item)
end

function dovecot_lua_notify_begin_txn(user)
  return { user = user.username, events = {} }
end

function dovecot_lua_notify_event_message_new(ctx, event)
  record(ctx, "message_new", event)
end

function dovecot_lua_notify_event_message_append(ctx, event)
  record(ctx, "message_append", event)
end

function dovecot_lua_notify_event_message_expunge(ctx, event)
  record(ctx, "message_expunge", event)
end

function dovecot_lua_notify_event_flags_set(ctx, event)
  record(ctx, "flags_set", event)
end

function dovecot_lua_notify_event_flags_clear(ctx, event)
  record(ctx, "flags_clear", event)
end

function dovecot_lua_notify_event_mailbox_create(ctx, event)
  record(ctx, "mailbox_create", event)
end

function dovecot_lua_notify_event_mailbox_delete(ctx, event)
  record(ctx, "mailbox_delete", event)
end

function dovecot_lua_notify_event_mailbox_rename(ctx, event)
  record(ctx, "mailbox_rename", event)
end

function dovecot_lua_notify_end_txn(ctx)
  if events_url == "" or #ctx.events == 0 then
    return
  end
  local request = client():request({ url = events_url, method = "POST" })
  request:add_header("Content-Type", "application/json")
  if internal_secret ~= "" then
    request:add_header("x-internal-secret", internal_secret)
  end
  request:set_payload(encode({ user = ctx.user, events = ctx.events }))
  local response = request:submit()
  local status = response:status()
  if status < 200 or status >= 300 then
    dovecot.i_warning("reloop-events: POST returned HTTP " .. tostring(status) .. " for " .. ctx.user)
  end
end
