#!/usr/bin/env bash
# Creates the project of the demo in /srv/shop, with a history that looks recent
# whenever the demo is recorded.
set -euo pipefail

export GIT_CONFIG_GLOBAL=/dev/null HOME=/home/deploy
git init -q --bare -b main ~/shop.git
git init -q -b main /srv/shop
cd /srv/shop

# commit AGE AUTHOR MESSAGE
commit() {
  local when
  when=$(date -d "-$1" -R)
  git add -A
  GIT_AUTHOR_DATE=$when GIT_COMMITTER_DATE=$when \
    git -c "user.name=$2" -c "user.email=$2@example.com" commit -q -m "$3"
}
# merge AGE AUTHOR BRANCH
merge() {
  local when
  when=$(date -d "-$1" -R)
  GIT_AUTHOR_DATE=$when GIT_COMMITTER_DATE=$when \
    git -c "user.name=$2" -c "user.email=$2@example.com" merge -q --no-ff --no-edit "$3"
}

mkdir -p config src/api src/web tests
cat >config/app.yml <<'YAML'
# Settings of the shop, read when it starts
server:
  host: 0.0.0.0
  port: 8080
  workers: 2
  timeout: 30s

cache:
  backend: redis
  ttl: 10m

search:
  results_per_page: 24
YAML
cat >config/nginx.conf <<'CONF'
upstream shop {
    server 127.0.0.1:8080;
}

server {
    listen 80;
    location / {
        proxy_pass http://shop;
    }
}
CONF
printf '# Shop\n\nThe online shop.\n' >README.md
printf 'def main():\n    serve()\n' >src/main.py
printf 'def search(words):\n    return []\n' >src/api/search.py
printf 'def pay(cart):\n    return True\n' >src/api/checkout.py
printf 'body { color: #222; }\n' >src/web/style.css
printf 'def test_search():\n    assert True\n' >tests/test_search.py
printf 'FROM python:3.14-slim\nCOPY . /app\n' >Dockerfile
commit '9 weeks' Ana 'feat: first version of the shop'
echo '# cache' >>src/api/search.py && commit '8 weeks' Kim 'perf(search): keep results for ten minutes'
git tag v1.0.0

git switch -q -c feature/checkout
echo '# card' >>src/api/checkout.py && commit '6 weeks' Sam 'feat(checkout): pay by card'
echo '# invoice' >>src/api/checkout.py && commit '5 weeks' Sam 'feat(checkout): send the invoice by e-mail'
git switch -q main
echo '.nav { display: flex; }' >>src/web/style.css && commit '37 days' Ana 'style(web): new navigation bar'
merge '4 weeks' Ana feature/checkout
git tag v1.1.0

git switch -q -c fix/slow-search
echo '# index' >>src/api/search.py && commit '20 days' Kim 'fix(search): use the index of the database'
echo '# slow' >>tests/test_search.py && commit '19 days' Kim 'test(search): fail above 200 ms'
git switch -q main
echo '# health' >>src/main.py && commit '15 days' Sam 'feat(api): add /health for the load balancer'
merge '12 days' Ana fix/slow-search

git switch -q -c feature/gift-cards
printf 'def gift(card):\n    return card\n' >src/api/gift.py && commit '5 days' Sam 'feat(gift): create a gift card'
echo '# expiry' >>src/api/gift.py && commit '2 days' Sam 'feat(gift): cards expire after one year'
git switch -q main
echo '# gzip' >>config/nginx.conf && commit '3 days' Kim 'perf(nginx): compress pages'
echo '# limits' >>src/main.py && commit '26 hours' Ana 'fix(api): refuse bodies above 10 MB'
echo 'Run make up.' >>README.md && commit '3 hours' Ana 'docs: how to start the shop'

git remote add origin ~/shop.git
git push -q --all origin
git push -q --tags origin
git fetch -q origin
git branch -q --set-upstream-to=origin/main main
git branch -q -d feature/checkout fix/slow-search
