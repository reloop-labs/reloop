# Runs before each user's own rules. The inbound KumoMTA adds X-Spam-Flag
# after its Rspamd check.
require ["fileinto"];

if header :is "X-Spam-Flag" "YES" {
  fileinto "Junk";
  stop;
}
