local kumo = require 'kumo'
local constants = require 'policy.constants'

-- Persistent NATS client
local nats_client
local function get_nats_client()
  if not nats_client then
    nats_client = kumo.nats.connect {
      servers = { constants.nats_url },
    }
  end
  return nats_client
end

-- Receive-only MX: accept mail addressed to any domain (recipient check gates
-- actual acceptance). Never allow relay_from — this MTA must not send outbound.
kumo.on('get_listener_domain', function(domain, listener, conn_meta)
  -- Omit relay_from: empty Lua {} serializes as a map; KumoMTA expects a
  -- sequence. No relay_from means nobody may use this as an outbound relay.
  return kumo.make_listener_domain {
    relay_to = true,
  }
end)

-- No SMTP AUTH — inbound is not a submission/relay endpoint
kumo.on('smtp_server_auth_plain', function(authz, authc, password, conn_meta)
  print("[INBOUND AUTH] Rejected AUTH attempt from " .. tostring(authc))
  return false
end)

-- Block HTTP inject / outbound generation entirely
kumo.on('http_server_validate_auth_basic', function(user, password)
  return false
end)

kumo.on('http_message_generated', function(msg)
  print("[INBOUND HTTP] Rejected outbound inject attempt id=" .. tostring(msg:id()))
  kumo.reject(550, "5.7.1 Inbound MTA does not accept outbound mail")
end)

-- Validate recipient mailbox before accepting the message
kumo.on('smtp_server_rcpt_to', function(recipient, conn_meta)
  local recipient_str = recipient.email or tostring(recipient)
  print("[INBOUND RCPT TO] Checking recipient: " .. tostring(recipient_str))

  local client = kumo.http.build_client({
    danger_accept_invalid_certs = true
  })

  local target_url = constants.check_recipient_url .. "/v1/check-recipient"
  local payload = { email = recipient_str }
  local payload_str = kumo.serde.json_encode(payload)

  local ok, resp = pcall(function()
    local req = client:post(target_url)
    return req
      :header("Content-Type", "application/json")
      -- Domain (and other APIs) require a non-empty User-Agent; omit and
      -- check-recipient returns 400, which we treat as "user unknown".
      :header("User-Agent", "ReloopInbound/1.0")
      :body(payload_str)
      :send()
  end)

  if not ok then
    print("[INBOUND RCPT TO] Error contacting check-recipient: " .. tostring(resp))
    kumo.reject(451, "4.3.0 Temporary failure validating recipient")
    return
  end

  local code = resp:status_code()
  local body_text = resp:text()

  if code == 200 then
    local data = kumo.serde.json_parse(body_text)
    if data and data.allowed then
      print("[INBOUND RCPT TO] Allowed: " .. recipient_str)
    else
      print("[INBOUND RCPT TO] Rejected (not allowed): " .. recipient_str)
      kumo.reject(550, "5.1.1 User unknown")
    end
  elseif code >= 500 or code == 400 or code == 429 then
    -- Infrastructure / policy errors (e.g. missing User-Agent was 400) should
    -- soft-fail so the sender retries rather than permanently bouncing.
    print("[INBOUND RCPT TO] Temporary failure (status " .. tostring(code) .. "): " .. recipient_str .. " body=" .. tostring(body_text))
    kumo.reject(451, "4.3.0 Temporary failure validating recipient")
  else
    print("[INBOUND RCPT TO] Rejected (status " .. tostring(code) .. "): " .. recipient_str)
    kumo.reject(550, "5.1.1 User unknown")
  end
end)

-- Process received inbound email: RSpamD scan → NATS publish → LMTP to the mail store
kumo.on('smtp_server_message_received', function(msg)
  local msg_id = msg:id()
  print("[INBOUND] [" .. msg_id .. "] Processing inbound email")

  -- 1. RSpamD spam check + header injection
  local client = kumo.http.build_client({
    danger_accept_invalid_certs = true
  })
  local ok_rspamd, resp_rspamd = pcall(function()
    local req = client:post(constants.rspamd_url)
    return req:body(msg:get_data()):send()
  end)

  local rspamd_score = nil
  local rspamd_action = nil
  local rspamd_symbols = {}

  if ok_rspamd then
    local code = resp_rspamd:status_code()
    if code == 200 then
      local data = kumo.serde.json_parse(resp_rspamd:text())
      if data then
        rspamd_score = data['score']
        rspamd_action = data['action']

        -- Collect top symbol names for X-Spam-Status
        if data['symbols'] then
          for name, _ in pairs(data['symbols']) do
            table.insert(rspamd_symbols, name)
          end
        end

        -- Hard reject high-confidence spam at SMTP level
        if rspamd_score and rspamd_score >= 15 then
          print("[INBOUND RSPAMD] [" .. msg_id .. "] Rejected spam (score: " .. tostring(rspamd_score) .. ")")
          kumo.reject(550, 'Message rejected as spam')
          return
        end

        -- Inject X-Spam-* headers into the message for downstream processing
        local is_spam = rspamd_action == "reject" or rspamd_action == "add header" or (rspamd_score and rspamd_score >= 5)
        local flag_value = is_spam and "YES" or "NO"
        local status_prefix = is_spam and "Yes" or "No"
        local symbols_str = table.concat(rspamd_symbols, ",")
        local status_value = status_prefix .. ", score=" .. tostring(rspamd_score or 0) .. " required=5 tests=" .. symbols_str

        msg:append_header('X-Spam-Score', tostring(rspamd_score or 0))
        msg:append_header('X-Spam-Flag', flag_value)
        msg:append_header('X-Spam-Status', status_value)
        msg:append_header('X-Spam-Action', rspamd_action or "no action")

        print("[INBOUND RSPAMD] [" .. msg_id .. "] Passed (score: " .. tostring(rspamd_score) .. ", action: " .. tostring(rspamd_action) .. ", flag: " .. flag_value .. ")")
      end
    else
      print("[INBOUND RSPAMD] [" .. msg_id .. "] Warning: check returned HTTP " .. tostring(code))
    end
  else
    print("[INBOUND RSPAMD] [" .. msg_id .. "] Warning: failed to connect: " .. tostring(resp_rspamd))
  end

  -- 2. Publish raw message to NATS for inbox service processing
  local nc = get_nats_client()
  -- Envelope recipients (RCPT TO), so consumers file BCC'd mail correctly
  -- instead of guessing from the To header.
  local recipients = {}
  local ok_list, list = pcall(function() return msg:recipient_list() end)
  if not (ok_list and type(list) == "table") then
    local ok_one, one = pcall(function() return msg:recipient() end)
    list = (ok_one and one) and { one } or {}
  end
  for _, recip in ipairs(list) do
    table.insert(recipients, tostring(recip.email or recip))
  end

  local ok, err = pcall(function()
    local payload = {
      rawMessage = msg:get_data(),
      recipients = recipients,
    }
    nc:publish {
      subject = 'kumomta.inbound_received',
      payload = kumo.serde.json_encode(payload),
    }
  end)

  if not ok then
    -- The mail store (LMTP, below) is the source of truth; NATS only feeds
    -- side consumers such as the deliverability tester, so never bounce for it.
    print("[INBOUND] [" .. msg_id .. "] FAILED to publish to NATS (continuing): " .. tostring(err))
    nats_client = nil
  end

  -- 3. Deliver to the mail store (Dovecot) over LMTP. Only this internal
  -- routing domain has a real destination; every other queue is blackholed
  -- below, so this MTA still never sends mail to the internet. The spool
  -- keeps the message and retries while Dovecot is unreachable.
  msg:set_meta('routing_domain', constants.mailstore_routing_domain)

  print("[INBOUND] [" .. msg_id .. "] Queued for LMTP delivery to the mail store")
end)

kumo.on('get_queue_config', function(domain, tenant, campaign, routing_domain)
  if routing_domain == constants.mailstore_routing_domain then
    return kumo.make_queue_config {
      retry_interval = '1 minute',
      max_retry_interval = '10 minutes',
      max_age = '5 days',
      protocol = {
        smtp = {
          mx_list = { constants.mailstore_lmtp },
          ehlo_domain = constants.hostname,
        },
      },
    }
  end

  -- Defense in depth: anything else must never leave this host.
  print("[INBOUND QUEUE] Refusing egress for domain=" .. tostring(domain) .. " routing_domain=" .. tostring(routing_domain))
  return kumo.make_queue_config {
    max_age = '1 second',
    protocol = {
      smtp = {
        mx_list = { '127.0.0.1:1' },
        ehlo_domain = constants.hostname,
      },
    },
  }
end)

kumo.on('get_egress_path_config', function(routing_domain, egress_source, site_name)
  if routing_domain == constants.mailstore_routing_domain then
    -- Internal network hop to Dovecot, which has no TLS on LMTP.
    return kumo.make_egress_path {
      use_lmtp = true,
      enable_tls = 'Disabled',
    }
  end
  return kumo.make_egress_path {}
end)
