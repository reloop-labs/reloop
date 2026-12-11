//! Groups the records of `dns_config.requested` the way the dashboard does:
//! DKIM, sending (SPF), DMARC, receiving (MX) and tracking (CNAME). Port of
//! `groupDnsConfigRecords`; falls back to value and type heuristics when
//! `purpose` / `recordTypeName` are absent (older payloads).

use serde::Serialize;

use crate::{models, render::contexts::DnsRecord};

/// Records one mail lists at most; real domains have under ten.
pub const MAX_RECORDS: usize = 50;

/// One row of the DNS table in the mail (`EmailDnsRecord`).
pub type EmailDnsRecord = DnsRecord;

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupedRecords {
	pub dkim_records: Vec<EmailDnsRecord>,
	pub sending_records: Vec<EmailDnsRecord>,
	pub dmarc_records: Vec<EmailDnsRecord>,
	pub receiving_records: Vec<EmailDnsRecord>,
	pub tracking_records: Vec<EmailDnsRecord>,
}

struct View<'a> {
	record: &'a models::DnsRecord,
	kind: String,
	record_type: String,
	name: String,
	value: &'a str,
	purpose: Option<String>,
}

impl<'a> View<'a> {
	fn new(record: &'a models::DnsRecord) -> Self {
		let record_type = record.kind.as_deref().unwrap_or_default().to_uppercase();
		let type_name = record
			.record_type_name
			.as_deref()
			.unwrap_or_default()
			.to_uppercase();
		Self {
			kind: if type_name.is_empty() {
				record_type.clone()
			} else {
				type_name
			},
			record_type,
			name: record.name.as_deref().unwrap_or_default().to_lowercase(),
			value: record.value.as_deref().unwrap_or_default().trim(),
			purpose: record.purpose.as_deref().map(str::to_lowercase),
			record,
		}
	}

	fn is_mx(&self) -> bool {
		self.kind == "MX" || self.record_type == "MX"
	}

	fn is_dkim(&self) -> bool {
		self.kind == "DKIM"
			|| self.value.starts_with("v=DKIM1")
			// Legacy CNAME-based DKIM selectors.
			|| (self.record_type == "CNAME" && self.name.contains("_domainkey"))
	}

	fn is_dmarc(&self) -> bool {
		self.kind == "DMARC"
			|| self.value.starts_with("v=DMARC1")
			|| self.name.starts_with("_dmarc")
	}

	fn is_spf(&self) -> bool {
		self.kind == "SPF" || self.value.to_lowercase().starts_with("v=spf1")
	}

	fn is_receiving(&self) -> bool {
		self.purpose.as_deref() == Some("receiving")
			|| (self.is_mx() && self.value.to_lowercase().starts_with("inbound."))
	}

	fn is_tracking(&self) -> bool {
		if self.purpose.as_deref() == Some("tracking") {
			return true;
		}
		// The tracking host is a CNAME; DKIM selectors never count.
		!self.is_dkim() && (self.kind == "CNAME" || self.record_type == "CNAME")
	}

	fn to_email(&self) -> EmailDnsRecord {
		let r = self.record;
		let record_type = r.kind.clone().unwrap_or_default();
		EmailDnsRecord {
			record_type_name: r
				.record_type_name
				.clone()
				.unwrap_or_else(|| record_type.clone()),
			record_type,
			name: r.name.clone().unwrap_or_default(),
			value: r.value.clone().unwrap_or_default(),
			ttl: r.ttl.clone().unwrap_or_else(|| "Auto".to_string()),
			priority: r.priority.map(|p| p.round() as i64),
		}
	}
}

/// A record may appear in several groups, as in TypeScript.
pub fn group(records: &[models::DnsRecord]) -> GroupedRecords {
	let views: Vec<View> = records.iter().take(MAX_RECORDS).map(View::new).collect();
	let pick = |test: &dyn Fn(&View) -> bool| -> Vec<EmailDnsRecord> {
		views
			.iter()
			.filter(|v| test(v))
			.map(View::to_email)
			.collect()
	};
	GroupedRecords {
		dkim_records: pick(&|v| v.is_dkim()),
		sending_records: pick(&|v| v.is_spf()),
		dmarc_records: pick(&|v| v.is_dmarc()),
		receiving_records: pick(&|v| v.is_receiving()),
		tracking_records: pick(&|v| v.is_tracking()),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn record(kind: &str, name: &str, value: &str) -> models::DnsRecord {
		models::DnsRecord {
			kind: Some(kind.into()),
			name: Some(name.into()),
			value: Some(value.into()),
			..Default::default()
		}
	}

	fn names(records: &[EmailDnsRecord]) -> Vec<&str> {
		records.iter().map(|r| r.name.as_str()).collect()
	}

	#[test]
	fn groups_legacy_records_by_value_and_type() {
		let mut mx = record("MX", "acme.com", "inbound.reloop.sh");
		mx.priority = Some(10.0);
		let grouped = group(&[
			record("TXT", "rl._domainkey.acme.com", "v=DKIM1; k=rsa; p=abc"),
			record("TXT", "acme.com", "v=spf1 include:reloop.sh ~all"),
			record("TXT", "_dmarc.acme.com", "v=DMARC1; p=none"),
			mx,
			record("CNAME", "track.acme.com", "t.reloop.sh"),
			record("CNAME", "s1._domainkey.acme.com", "s1.dkim.reloop.sh"),
		]);
		assert_eq!(
			names(&grouped.dkim_records),
			["rl._domainkey.acme.com", "s1._domainkey.acme.com"]
		);
		assert_eq!(names(&grouped.sending_records), ["acme.com"]);
		assert_eq!(names(&grouped.dmarc_records), ["_dmarc.acme.com"]);
		assert_eq!(names(&grouped.receiving_records), ["acme.com"]);
		assert_eq!(grouped.receiving_records[0].priority, Some(10));
		assert_eq!(names(&grouped.tracking_records), ["track.acme.com"]);
		assert_eq!(grouped.sending_records[0].ttl, "Auto");
		assert_eq!(grouped.sending_records[0].record_type_name, "TXT");
	}

	#[test]
	fn purpose_and_type_name_win() {
		let mut spf = record("TXT", "send.acme.com", "anything");
		spf.record_type_name = Some("SPF".into());
		let mut mx = record("MX", "acme.com", "mx.elsewhere.test");
		mx.purpose = Some("receiving".into());
		let mut tracking = record("TXT", "t.acme.com", "x");
		tracking.purpose = Some("Tracking".into());
		let grouped = group(&[spf, mx, tracking]);
		assert_eq!(names(&grouped.sending_records), ["send.acme.com"]);
		assert_eq!(grouped.sending_records[0].record_type_name, "SPF");
		assert_eq!(names(&grouped.receiving_records), ["acme.com"]);
		assert_eq!(names(&grouped.tracking_records), ["t.acme.com"]);
	}

	#[test]
	fn record_count_is_capped() {
		let many: Vec<models::DnsRecord> = (0..500)
			.map(|i| record("CNAME", &format!("t{i}.x.com"), "y"))
			.collect();
		assert_eq!(group(&many).tracking_records.len(), MAX_RECORDS);
	}
}
