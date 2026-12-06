#!/usr/bin/env bash
# Signs in through the Caddy stack with a forged X-Forwarded-For and checks that the account's
# sign-in history (what the security page reads) does not show the forged address. Used by the
# `docker` job of ci.yml:  bash tests/docker/caddy-forwarded.sh https://localhost ci ci-password-123
set -euo pipefail

base=${1:?usage: caddy-forwarded.sh <https-origin> <user> <password>}
user=${2:?}
password=${3:?}
forged=203.0.113.9

login=$(curl -ksf -X POST -H 'X-Azazel: 1' -H "Origin: $base" -H 'Content-Type: application/json' \
  -H "X-Forwarded-For: $forged" \
  -d "{\"user\":\"$user\",\"password\":\"$password\",\"bearer\":true}" "$base/api/login")
token=$(printf '%s' "$login" | sed -n 's/.*"token":"\([^"]*\)".*/\1/p')
test -n "$token" || { echo "no token in the sign-in answer" >&2; exit 1; }

sessions=$(curl -ksf -H "Authorization: Bearer $token" "$base/api/account/sessions")
printf '%s' "$sessions" | grep -q '"history":\[{' || { echo "no sign-in history: $sessions" >&2; exit 1; }
if printf '%s' "$sessions" | grep -q "$forged"; then
  echo "the forged X-Forwarded-For reached the sign-in history: $sessions" >&2
  exit 1
fi
echo "forged X-Forwarded-For ignored"
