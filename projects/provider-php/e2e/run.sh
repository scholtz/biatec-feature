#!/usr/bin/env bash
# Starts the all-in-one image of Biatec Feature and runs tests/E2e against it. Needs docker, PHP
# and `composer install`. The image can be given in BIATEC_IMAGE.
set -euo pipefail
cd "$(dirname "$0")/.."
image=${BIATEC_IMAGE:-ghcr.io/scholtz/biatec-feature/all-in-one:1.1.0}
name=bf-php-e2e-$$
trap 'status=$?; [ $status = 0 ] || docker logs --tail 50 "$name" 2>&1 | grep -vE "^ +[0-9a-f]{48}$" || true; docker rm -f -v "$name" > /dev/null' EXIT
password=$(od -An -N24 -tx1 /dev/urandom | tr -d ' \n')
docker run -d --name "$name" -p 127.0.0.1::8080 -p 127.0.0.1::8016 -e "BOOTSTRAP_ADMIN_PASSWORD=$password" "$image" > /dev/null
for _ in $(seq 180); do
  docker logs "$name" 2>&1 | grep '^all-in-one: ready' > /dev/null && break
  sleep 1
done
export BIATEC_TEST_PASSWORD=$password
export BIATEC_TEST_GUI="http://$(docker port "$name" 8080/tcp | head -n 1)"
export BIATEC_TEST_OFREP="http://$(docker port "$name" 8016/tcp | head -n 1)"
vendor/bin/phpunit --testsuite e2e --fail-on-skipped
