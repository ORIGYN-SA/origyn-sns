#!/usr/bin/env bash

# The unpause of swapic_dex, run by the manual jobs "swapic_dex production unpause" and
# "swapic_dex staging unpause" of scripts/ci-cd/.swapic_dex.yml, never by hand. A guardian key
# cannot unpause: on ic this proposes the safety function of the ORIGYN SNS (2006) with the
# actions that unpause, and the DEX unpauses when the vote is adopted; on staging the pipeline
# key, the staging DEX's governance caller, runs the same actions directly.
#
# SWAPIC_DEX_UNPAUSE names what to unpause, words separated by spaces or commas (default all):
#   all                   every switch and every token that is paused now
#   swaps, deposits, withdrawals, add_liquidity, remove_liquidity
#                         one switch
#   a token               its ledger id, or its symbol in swapic_dex-tokens-<network>.txt
# Only what is paused now goes into the actions. When nothing it names is paused, or an unpause
# proposal is still open, it sends nothing.

set -o pipefail

CHAIN_NETWORK=${1:-ic}
if [[ ! $CHAIN_NETWORK =~ ^(ic|staging)$ ]]; then
  echo "Usage: $0 [ic|staging]" >&2
  exit 2
fi
if [[ $CHAIN_NETWORK == "ic" && ! ${CI_COMMIT_TAG:-} =~ ^swapic_dex-v[0-9]+\.[0-9]+\.[0-9]+(-install)?$ ]]; then
  echo "Error: the ic unpause runs only in the tag pipeline of a swapic_dex release (found '${CI_COMMIT_TAG:-}')." >&2
  exit 2
fi

. ./scripts/canister-deploy/swapic_dex-chain.sh

DID_FILE="backend/canisters/swapic_dex/api/can.did"
TOKENS_FILE="scripts/canister-deploy/swapic_dex-tokens-$CHAIN_NETWORK.txt"
SAFETY_FUNCTION_ID=2006
URL="https://github.com/ORIGYN-SA/origyn-sns/commit/${CI_COMMIT_SHA:-}"
SWITCHES="swaps deposits withdrawals add_liquidity remove_liquidity"

command -v didc > /dev/null || {
  echo "Error: the unpause needs didc." >&2
  exit 1
}

CONFIG=$(dfx canister call "$DEX_ID" get_config '()' --query --network ic --output json --candid "$DID_FILE") || {
  echo "Error: get_config of $DEX_ID failed." >&2
  exit 1
}

# The paused tokens, "ledger symbol" per line.
PAUSED_TOKENS=""
AFTER="null"
while true; do
  PAGE=$(dfx canister call "$DEX_ID" get_tokens "(record { start_after = $AFTER; limit = opt (500 : nat32) })" --query --network ic --output json --candid "$DID_FILE") || {
    echo "Error: get_tokens of $DEX_ID failed." >&2
    exit 1
  }
  jq -e 'type == "array"' <<< "$PAGE" > /dev/null || {
    echo "Error: get_tokens of $DEX_ID gave no list: $PAGE" >&2
    exit 1
  }
  [[ $(jq 'length' <<< "$PAGE") -eq 0 ]] && break
  PAUSED_TOKENS="$PAUSED_TOKENS$(jq -r '.[] | select(.paused) | "\(.ledger) \(.symbol)"' <<< "$PAGE")
"
  AFTER="opt principal \"$(jq -r '.[-1].ledger' <<< "$PAGE")\""
done
PAUSED_TOKENS=$(sed '/^$/d' <<< "$PAUSED_TOKENS")

NAMED_SWITCHES=""
NAMED_TOKENS=""
for word in $(tr ',' ' ' <<< "${SWAPIC_DEX_UNPAUSE:-all}"); do
  case $word in
    all)
      NAMED_SWITCHES="$NAMED_SWITCHES $SWITCHES"
      NAMED_TOKENS="$NAMED_TOKENS $(cut -d ' ' -f 1 <<< "$PAUSED_TOKENS" | tr '\n' ' ')"
      ;;
    swaps | deposits | withdrawals | add_liquidity | remove_liquidity)
      NAMED_SWITCHES="$NAMED_SWITCHES $word"
      ;;
    *)
      ledger=""
      if [[ $word =~ ^[a-z0-9]{5}(-[a-z0-9]{5})*-[a-z0-9]{3}$ ]]; then
        ledger=$word
      elif [[ -s $TOKENS_FILE ]]; then
        ledger=$(awk -v symbol="$word" '$1 !~ /^#/ && $3 == symbol { print $1; exit }' "$TOKENS_FILE")
      fi
      if [[ -z $ledger ]]; then
        echo "Error: SWAPIC_DEX_UNPAUSE names '$word', which is neither all, a switch ($SWITCHES), a ledger id nor a symbol of $TOKENS_FILE." >&2
        exit 2
      fi
      NAMED_TOKENS="$NAMED_TOKENS $ledger"
      ;;
  esac
done

# The actions, with only what is paused now, and the lines that tell voters what they unpause.
FIELDS=""
LINES=""
COUNT=0
for switch in $SWITCHES; do
  [[ " $NAMED_SWITCHES " == *" $switch "* ]] || continue
  if [[ $(jq -r --arg switch "$switch" '.paused[$switch]' <<< "$CONFIG") == "true" ]]; then
    FIELDS="$FIELDS $switch = opt false;"
    LINES="$LINES
- the switch $switch"
  else
    echo "The switch $switch is not paused: left out."
  fi
done
ACTIONS=""
if [[ -n $FIELDS ]]; then
  ACTIONS="
  variant { SetPaused = record {$FIELDS } };"
  COUNT=1
fi
for ledger in $(tr ' ' '\n' <<< "$NAMED_TOKENS" | sed '/^$/d' | sort -u); do
  symbol=$(awk -v ledger="$ledger" '$1 == ledger { print $2; exit }' <<< "$PAUSED_TOKENS")
  if [[ -z $symbol ]]; then
    echo "The token $ledger is not paused, or not approved: left out."
    continue
  fi
  ACTIONS="$ACTIONS
  variant { SetTokenPaused = record { ledger = principal \"$ledger\"; paused = false } };"
  LINES="$LINES
- the token $symbol ($ledger)"
  COUNT=$((COUNT + 1))
done
if [[ $COUNT -eq 0 ]]; then
  echo "Nothing that SWAPIC_DEX_UNPAUSE names is paused: nothing is sent."
  exit 0
fi
if [[ $COUNT -gt 20 ]]; then
  echo "Error: that is $COUNT actions, more than the 20 one vote may carry: name fewer tokens in SWAPIC_DEX_UNPAUSE." >&2
  exit 1
fi

HEX=$(didc encode -d "$DID_FILE" -t "(vec SafetyAction)" "(vec {$ACTIONS
})") || exit 1
echo "Unpausing on $DEX_ID:"
didc decode -d "$DID_FILE" -t "(vec SafetyAction)" "$HEX" || exit 1

if [[ $CHAIN_NETWORK == "staging" ]]; then
  PIPELINE=$(dfx identity get-principal) || exit 1
  if [[ $(jq -r '.sns_governance' <<< "$CONFIG") != "$PIPELINE" ]]; then
    echo "Error: the staging DEX's governance caller is $(jq -r '.sns_governance' <<< "$CONFIG"), not the pipeline key $PIPELINE: run a pipeline with REINSTALL_STAGING=swapic_dex first." >&2
    exit 1
  fi
  VALIDATION=$(dfx canister call "$DEX_ID" validate_safety_actions "$HEX" --type raw --network ic --output json --candid "$DID_FILE") || exit 1
  if ! jq -e '.Ok' <<< "$VALIDATION" > /dev/null; then
    echo "Error: the staging DEX refused the actions: $VALIDATION" >&2
    exit 1
  fi
  jq -r '.Ok' <<< "$VALIDATION"
  dfx canister call "$DEX_ID" safety_actions "$HEX" --type raw --network ic --candid "$DID_FILE" || exit 1
  echo "Unpaused. The switches of $DEX_ID now (true is paused): $(dfx canister call "$DEX_ID" get_config '()' --query --network ic --output json --candid "$DID_FILE" | jq -c '.paused')"
  exit 0
fi

# ic: a vote on the safety function.
read_sns_functions
if [[ $(sns_function_of safety_actions) != "$SAFETY_FUNCTION_ID" ]]; then
  echo "Error: safety_actions of $DEX_ID is not SNS function $SAFETY_FUNCTION_ID: run the job 'swapic_dex production register functions' and wait until its proposals are adopted." >&2
  exit 1
fi
read_open_proposals
OPEN=$(open_proposals_where "(.ExecuteGenericNervousSystemFunction?.function_id // \"\" | tostring | gsub(\"_\"; \"\")) == \"$SAFETY_FUNCTION_ID\"")
if [[ -n $OPEN ]]; then
  echo "Error: the safety proposal $OPEN is still open: run this job again once it is decided." >&2
  exit 1
fi
SUMMARY=$(candid_text "Unpauses on the Swapic DEX $DEX_ID:
$LINES

A guardian key paused them (or the DEX itself paused a token); only a vote unpauses. Check why they were paused, and that the cause is fixed, before you vote.")
send_sns_proposal "(record {
  title = \"Unpause the Swapic DEX\";
  url = \"$URL\";
  summary = \"$SUMMARY\";
  action = opt variant { ExecuteGenericNervousSystemFunction = record {
    function_id = $SAFETY_FUNCTION_ID : nat64;
    payload = blob \"$(sed 's/../\\&/g' <<< "$HEX")\";
  } };
})"
