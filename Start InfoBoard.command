#!/bin/bash
set -e
cd "$(dirname "$0")"

echo "=========================================="
echo "  Congregation InfoBoard"
echo "=========================================="
echo ""

if [ ! -x ".venv/bin/python3" ]; then
  echo "First-time setup: creating local environment..."
  python3 -m venv .venv
  echo "Installing browser sync and PDF display support..."
  .venv/bin/pip install -q --upgrade pip
  .venv/bin/pip install -q -r requirements.txt
  echo "Setup complete!"
  echo ""
fi

(sleep 2 && open "http://localhost:8085/") &
exec .venv/bin/python3 server.py --port 8085
