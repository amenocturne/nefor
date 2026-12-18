#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"
flow_lead_may_await
mkdir -p directory-probe
cd directory-probe
printf '%s\n' 'violet workflow payload' > flow-directory-probe.txt
