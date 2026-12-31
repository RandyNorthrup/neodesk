# The ad blocker's list

`blocked` is the block list that comes with NeoDesk, so that the ad blocker works without a network from the first start.
On a running system, `neodesk-adblock update` fetches a new one every week into `/var/lib/neodesk-adblock/`.

- Source: [AdGuard DNS filter](https://github.com/AdguardTeam/AdGuardSDNSFilter)
- License: GPL-3.0 (`LICENSE`). The list is a data file of its own; NeoDesk's programs are under the MIT license.
- Changes: only the rules that name a host whole, as plain names, without the names that another one covers.

One name per line: the name and everything below it is blocked. A name after `!` stays reachable.

To refresh it before a release:

```bash
mkdir -p /tmp/list/var/lib/neodesk-adblock
cargo run -p neodesk-adblock -- update /tmp/list
cp /tmp/list/var/lib/neodesk-adblock/blocked data/adblock/blocked
```
