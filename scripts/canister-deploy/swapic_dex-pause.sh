#!/usr/bin/env bash

# The pause button of swapic_dex. The manual jobs "swapic_dex production pause" and "swapic_dex
# staging pause" of scripts/ci-cd/.swapic_dex.yml run it, never a person. It calls
# guardian_pause with the pipeline key, the DEX's guardian key: on ic the key of
# swapic_dex-guardians-ic.did, on staging the key of the staging reinstall. A guardian key can
# pause, never unpause: only an SNS vote on the safety function unpauses.
#
# SWAPIC_DEX_PAUSE names what to pause, words separated by spaces or commas (default all):
#   all                   the five switches
#   swaps, deposits, withdrawals, add_liquidity, remove_liquidity
#                         one switch
#   a token               its ledger id, or its symbol in swapic_dex-tokens-<network>.txt
# Pausing what is paused already changes nothing, so the job may run again. It needs only dfx
# and the key: dfx types the argument with can.did, so nothing is downloaded before the pause.

set -o pipefail

CHAIN_NETWORK=${1:-ic}
if [[ ! $CHAIN_NETWORK =~ ^(ic|staging)$ ]]; then
  echo "Usage: $0 [ic|staging]" >&2
  exit 2
fi
if [[ $CHAIN_NETWORK == "ic" && ! ${CI_COMMIT_TAG:-} =~ ^swapic_dex-v[0-9]+\.[0-9]+\.[0-9]+(-install)?$ ]]; then
  echo "Error: the ic pause runs only in the tag pipeline of a swapic_dex release (found '${CI_COMMIT_TAG:-}')." >&2
  exit 2
fi

. ./scripts/canister-deploy/swapic_dex-chain.sh

DID_FILE="backend/canisters/swapic_dex/api/can.did"
TOKENS_FILE="scripts/canister-deploy/swapic_dex-tokens-$CHAIN_NETWORK.txt"

TARGETS=""
for word in $(tr ',' ' ' <<< "${SWAPIC_DEX_PAUSE:-all}"); do
  case $word in
    all)
      TARGETS="$TARGETS
  variant { Switch = variant { Swaps } };
  variant { Switch = variant { Deposits } };
  variant { Switch = variant { Withdrawals } };
  variant { Switch = variant { AddLiquidity } };
  variant { Switch = variant { RemoveLiquidity } };"
      ;;
    swaps) TARGETS="$TARGETS
  variant { Switch = variant { Swaps } };" ;;
    deposits) TARGETS="$TARGETS
  variant { Switch = variant { Deposits } };" ;;
    withdrawals) TARGETS="$TARGETS
  variant { Switch = variant { Withdrawals } };" ;;
    add_liquidity) TARGETS="$TARGETS
  variant { Switch = variant { AddLiquidity } };" ;;
    remove_liquidity) TARGETS="$TARGETS
  variant { Switch = variant { RemoveLiquidity } };" ;;
    *)
      ledger=""
      if [[ $word =~ ^[a-z0-9]{5}(-[a-z0-9]{5})*-[a-z0-9]{3}$ ]]; then
        ledger=$word
      elif [[ -s $TOKENS_FILE ]]; then
        ledger=$(awk -v symbol="$word" '$1 !~ /^#/ && $3 == symbol { print $1; exit }' "$TOKENS_FILE")
      fi
      if [[ -z $ledger ]]; then
        echo "Error: SWAPIC_DEX_PAUSE names '$word', which is neither all, a switch (swaps, deposits, withdrawals, add_liquidity, remove_liquidity), a ledger id nor a symbol of $TOKENS_FILE." >&2
        exit 2
      fi
      TARGETS="$TARGETS
  variant { Token = principal \"$ledger\" };"
      ;;
  esac
done
if [[ -z $TARGETS ]]; then
  echo "Error: SWAPIC_DEX_PAUSE names nothing to pause." >&2
  exit 2
fi

# The DEX refuses a caller that is not a guardian key before the call runs; this says why.
CONFIG=$(dfx canister call "$DEX_ID" get_config '()' --query --network ic --output json --candid "$DID_FILE") || {
  echo "Error: get_config of $DEX_ID failed." >&2
  exit 1
}
PIPELINE=$(dfx identity get-principal) || exit 1
if ! jq -e --arg key "$PIPELINE" '.guardians | index($key) != null' <<< "$CONFIG" > /dev/null; then
  echo "Error: the pipeline key $PIPELINE is not a guardian key of $DEX_ID (guardians: $(jq -c '.guardians' <<< "$CONFIG"))." >&2
  if [[ $CHAIN_NETWORK == "staging" ]]; then
    echo "Run a pipeline with REINSTALL_STAGING=swapic_dex first: the staging reinstall makes the pipeline key the guardian." >&2
  fi
  exit 1
fi

ARGUMENT="(vec {$TARGETS
})"
echo "Pausing on $DEX_ID: $ARGUMENT"
RESULT=$(dfx canister call "$DEX_ID" guardian_pause "$ARGUMENT" --network ic --output json --candid "$DID_FILE") || {
  echo "Error: the call guardian_pause failed." >&2
  exit 1
}
if ! jq -e '.Ok' <<< "$RESULT" > /dev/null; then
  echo "Error: the DEX refused the pause: $RESULT" >&2
  exit 1
fi
echo "Paused. The switches of $DEX_ID now (true is paused): $(jq -c '.Ok' <<< "$RESULT")"
