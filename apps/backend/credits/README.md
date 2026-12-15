# Credits Service

`be-credits`, in Rust since 2.0.0 (the TypeScript service it replaced is in
git history): plans, credit balances, usage metering and Polar billing
(checkout, customer portal, webhooks).

Serves `/api/credits` on `PORT` (8023). Redis keys
(`credits:polar-webhook:<id>`, `credits:email-sent:<emailLogId>`), NATS
subjects and queue groups, error bodies (`message`, `why`, `fix`, `link`)
and OpenAPI operationIds are unchanged from the TS service. See
[`apps/backend/RUST.md`](../RUST.md).

```bash
bun run --filter=be-credits dev  # or: cargo run -p be-credits
cargo test -p be-credits         # DB tests skip (and pass) without `bun docker:up`
```

## Endpoints

| Method | Path | Auth | Handler |
| --- | --- | --- | --- |
| GET | `/v1/usage` | `Auth` | `routes/credits/get_usage.rs` |
| GET | `/v1/plan` | `Auth` | `routes/credits/get_plan.rs` |
| GET | `/v1/org-plans` | `AuthNoOrg` | `routes/credits/list_org_plans.rs` |
| GET | `/v1/transactions` | `Auth` | `routes/credits/list_transactions.rs` (latest 50) |
| POST | `/v1/topup` | `AuthAdmin` | `routes/credits/topup.rs` |
| POST | `/v1/billing/checkout` | `AuthSession`, owner/admin | `routes/billing/checkout.rs` |
| POST | `/v1/billing/credits/checkout` | `AuthSession`, owner/admin | `routes/billing/credits_checkout.rs` |
| POST | `/v1/billing/portal` | `AuthSession`, owner/admin | `routes/billing/portal.rs` |
| GET | `/v1/billing/periods` | `Auth` | `routes/billing/periods.rs` (latest 24) |
| PATCH | `/v1/billing/admin/organizations/{organizationId}/plan` | `AuthAdmin` | `routes/billing/patch_plan.rs` |
| POST | `/v1/webhooks/polar` | Standard Webhooks signature | `routes/webhooks/polar.rs` |

Plus `/`, `/agent-card.json` and `/health` (`routes/landing.rs`).

## NATS

| Subject | Queue group | Handler |
| --- | --- | --- |
| `organization.created` | `credits-org-created-worker` | `subscribers/organization.rs`: provision billing rows, then the Polar customer |
| `email.sent` | `credits-email-sent-worker` | `subscribers/email.rs`: record the send's credits once |
| `inbox.inbound_received` | `credits-inbound-received-worker` | `subscribers/inbound.rs` → `receive_charge.rs`: one credit per non-spam received email |

After a charge, `usage_events.rs` publishes `usage.updated`, meters overage
to Polar and publishes `quota.exceeded` / `quota.warning`.

## Layout

| Area | Files |
| --- | --- |
| Boot, routes, OpenAPI | `main.rs`, `app.rs` |
| State, env, errors, bodies | `state.rs`, `config.rs`, `errors.rs`, `validate.rs`, `models/` |
| Billing rows | `org_billing.rs`: provisioning, period rollover, prepaid expiry, Polar customer links, credit-pack grants and refunds |
| Polar | `polar/http.rs` (client), `polar/catalog.rs` (product ↔ plan, 5 min cache), `polar/webhook.rs` (signature, event handling) |
| Dedupe, billing roles | `idempotency.rs`, `billing_access.rs` |
| SQL | `db/credits.rs`, `db/billing.rs` (provisioning SQL stays in `org_billing.rs` next to its locking rules) |

Plan changes, period close, refills, ledger inserts and inbox caps are in
`reloop_service::org_plan`; period math, prepaid credits, credit-pack
prices and plan names in `reloop_service::billing`. The send path uses the
same code, so both agree on balances.

## Money and concurrency

- Amounts are integer cents and counts are whole emails; nothing goes
  through `f64`. Payload numbers that are not integers are treated as
  missing.
- Every balance change happens with `organization_credits` locked
  (`org_billing::lock_org_billing`, `FOR UPDATE`, the lock the send path
  takes) and writes the ledger from `UPDATE … RETURNING`.
- A Polar delivery is claimed by `webhook-id` in Redis: done → 200 without
  re-running, in flight → 409, failure → claim released and 500 so Polar
  retries. Grants are also idempotent per order id and refunds per
  cumulative refunded amount, so a Redis outage costs a no-op, never a
  double grant.

## Changes from the TypeScript service

Fixes, all deliberate:

- **Auth before the body.** A request that fails auth gets 401 even when
  its body is also invalid (Elysia validated first and answered 400/422).
  Validation errors keep the status, `code` and field `path`; the message
  text differs.
- **Unknown organization.** `POST /v1/topup` and the admin plan change
  answer 404 for an organization that does not exist (the TS answered 500,
  the top-up with the failing SQL in `why`).
- **Webhooks.** A unique violation while linking a Polar customer runs in a
  savepoint (the TS aborted the whole transaction, and Polar retried
  forever). Events naming an unknown organization, and signed bodies that
  are not `{type, data}`, are answered without a retry loop (200 skipped,
  400). `webhook-timestamp` must be digits only; at most 16 signatures are
  checked. Partial-refund rounding is exact integer math. A credit grant and
  its customer link commit together.
- **Subscriptions.** A Polar subscription the org does not hold is
  adopted only when its product maps to a plan, it never ended
  (`revoked` / `canceled` / `incomplete_expired` are remembered as a
  `plan_change` ledger row with delta 0 and reference
  `polar_subscription_ended:<id>`), and the held one is not live; otherwise
  it is logged and skipped (200). The TS adopted any `active` one, so two
  paid subscriptions could take turns refilling the allowance, and a late
  `active` revived a revoked subscription.
- **Plan changes.** An organization has one subscription; plan changes
  happen on it, never on a second one.
  - **Upgrade:** applies now. Checkout changes the subscription's product
    with `proration_behavior: invoice` (Polar prorates and charges the card
    at once), and the webhook moves the org up with usage carried over:
    `credits_remaining` moves by the whole allowance difference from the
    current balance, so Pro (50,000) with 10,000 used becomes Growth
    (100,000) with 10,000 used and 90,000 left. The TS set it to `new
    monthly − credits_used`, which lost manual top-ups and charged
    prepaid-funded sends again.
  - **Downgrade:** not offered. Checkout answers 409 "Downgrades aren't
    available" for a cheaper plan; the customer cancels in the billing
    portal, keeps the paid plan until the period ends (then Free), and
    picks a plan after that. A cheaper product can still arrive from
    Polar's own customer portal, so the webhook applies a cheaper product for the
    subscription it holds only on Polar's first paid event of a period
    (the renewal), marked by a `period_reset` ledger row (delta 0,
    reference `polar_period:<subscription>:<period start>`); later events
    in that period keep the plan and balance. The marker is needed because
    the local rollover already moves the stored period before the renewal
    event arrives.
  - A plan change Polar answers 404 marks the held subscription ended
    (status `cancelled`) before the fresh checkout; a 422 is a 409 instead
    of a second subscription.
- **Rollover.** A local period rollover of a Polar-managed subscription
  that is not `active` (past due, paused, cancelled) refills at most the
  Free allowance; the webhook's `active` for that period tops it up to the
  plan. The TS refilled the paid plan for a renewal nobody paid.
- **Refund before grant.** An `order.refunded` that arrives before the
  order's `order.paid` is recorded (`polar_refund_pending:<order>:<cents>`,
  delta 0) and applied by the grant, so a refunded pack is never granted in
  full (the TS dropped the early refund).
- **Admin plan patch.** Limits must be integers in `0..=2147483647` (422,
  the TS answered 500); whole floats such as `5000.0` are accepted, as
  before. An unknown organization is 404. Changing `monthlyEmails` moves
  the current period's `credits_remaining` by the change (never below 0),
  so the grant applies now, not next period, and top-ups survive.
- **Top-up.** `amount` must be a whole number from 1 to 2147483647 that fits
  the balance (400, the TS answered 500 for `1.5`); unknown organization is
  404; the ledger's `balance_after` is the stored balance (the TS used a
  stale read).
- **`email.sent`.** The credits row is locked before the duplicate check, so
  concurrent copies charge once; the organization must match the
  `email_log` row; a negative `recipientCount` is ignored; an empty
  `emailLogId` is stored as NULL.
- **`inbox.inbound_received`.** Organization and spam status come from the
  `inbound_email` row, not the event.
- **Usage events.** Each step is independent (a failed `usage.updated`
  publish no longer skips Polar metering). No division by zero when
  `monthlyCredits` is 0. `quota.warning` also carries `organizationId`,
  `creditsUsed`, `monthlyCredits` and `periodEnd`, which the email service
  needs to send the warning at all.
- **Inbound charges.** Provisioning and rollover use the billing path
  (`lock_org_billing`), like `email.sent`, not the send path's
  `ensureActiveCredits`: an ended period refills from the plan with a
  `period_reset` row and moves the subscription period, expired prepaid
  credits are voided, and a new org gets plan and subscription rows. See
  `receive_charge.rs`.
- **Status precedence.** Auth runs before the body is parsed, so a request
  that is unauthenticated and has an invalid body answers 401 (Elysia
  validated the body first: 422 or 400).
- **Polar client.** `pagination.max_page` is read from a number or a
  numeric string, as the TS `Number(...)` did. Product listing stops after 50 pages; error bodies are
  capped at 2,000 bytes and logged at debug only (they can echo the billing
  email); meter events are sent in batches of 1,000 with the same ids.
- **Smaller.** "Today" is midnight UTC (the TS used the server's local
  midnight). The `convert_to_%` `LIKE` escapes `_`. `/v1/org-plans` is
  ordered by membership age. `/v1/transactions` breaks `created_at` ties by
  id. `database_error` / `topup_failed` log the cause instead of returning
  it. Checkout for a plan other than Pro/Growth is a 422 (Elysia's body
  schema), so the unreachable `invalidCheckoutPlan` 400 is gone.
  `INITIAL_CREDITS` was never used and is not read.
