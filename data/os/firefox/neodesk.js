// Firefox looks names up with the computer's DNS unless its user chooses a provider in Firefox's settings. In some
// countries it goes to Cloudflare by itself, past the DNS provider and the ad blocker that are chosen in NeoDesk.
pref("doh-rollout.enabled", false);
