# azazel behind Nginx Proxy Manager

`docker compose up -d` in this folder starts azazel (no published port) and Nginx Proxy Manager at
`172.30.0.2` on the network `azazel-edge`. azazel trusts that one address for `X-Forwarded-For` and
`X-Forwarded-Proto`. The proxy host is made in the admin page.

1. Copy `../../.env.example` to `.env` and set `AZAZEL_ADMIN_USER`, `AZAZEL_ADMIN_PASSWORD` and `AZAZEL_DOMAIN`.
   Optionally set `NPM_ADMIN_EMAIL` and `NPM_ADMIN_PASSWORD` to make the first NPM admin; otherwise finish the
   setup wizard at once, before anyone else reaches the page. Version 2.13 and later have no default login.
2. The admin page listens on `127.0.0.1:81` only. From your machine: `ssh -L 8181:127.0.0.1:81 <server>`, then
   open <http://127.0.0.1:8181>.
3. Hosts, Proxy Hosts, Add Proxy Host:
   - Details: domain name `AZAZEL_DOMAIN`; scheme `http`; forward hostname `azazel`; port `7420`;
     Websockets Support on; Block Common Exploits on.
   - SSL: request a new Let's Encrypt certificate; Force SSL on; HTTP/2 Support on; **HSTS off**, because azazel
     sends its own header and two would clash.
   - Advanced, custom Nginx configuration:

     ```
     proxy_read_timeout 1d;
     proxy_send_timeout 1d;
     ```

     NPM closes a socket idle for 90 seconds by default, which would cut the page's live connection.
4. Open `https://<AZAZEL_DOMAIN>`. The page has no sign-in form yet, so sign in with `POST /api/login` (see
   [docs/hosted.md](../../docs/hosted.md)); `https://<AZAZEL_DOMAIN>/health` answers without it.

NPM adds the client's address to the end of any `X-Forwarded-For` the client sent; azazel takes the last
address that is not the proxy. Only the proxy's address is trusted, not the subnet (see
[docs/hosted.md](../../docs/hosted.md#behind-a-reverse-proxy)).

Ports 80 and 443 are published on IPv4 only (`0.0.0.0`). NPM's nginx believes `X-Real-IP` from private
ranges, and Docker's userland proxy relays IPv6 visitors from the network gateway, `172.30.0.1`, which is a
private address: a visitor could forge `X-Real-IP` and it would become the client address azazel sees. Do not
publish the ports on IPv6 unless you have turned the userland proxy off (`"userland-proxy": false`) or
give the network its own IPv6 subnet.
