#!/usr/bin/env bash
# Keeps one open issue per scheduled workflow that fails: opened at the first failure,
# commented on at each one after it, closed by the next run that passes.
#
#   bash scripts/failure-issue.sh failure|success
#
# Environment: GH_TOKEN (issues: write), and the GITHUB_* variables of the run.
set -euo pipefail

result="${1:-}"
title="Scheduled run failing: $GITHUB_WORKFLOW"
run="$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID"
issues="repos/$GITHUB_REPOSITORY/issues"

# Anyone can open an issue under this title: only the workflows' own counts. An assignment, so
# an unanswered read stops here rather than open a second issue.
opened=$(gh api "$issues?state=open&creator=github-actions%5Bbot%5D&per_page=100")
number=$(jq -r --arg title "$title" \
  'map(select(.title == $title and .pull_request == null))[0].number // empty' <<<"$opened")

case "$result" in
  failure)
    if [ -n "$number" ]; then
      gh api "$issues/$number/comments" -f body="Failed again: $run" --jq .html_url
    else
      body="The scheduled run of the $GITHUB_WORKFLOW workflow failed: $run

The next run that passes closes this issue. Once the fix is on \`main\`, start one from the workflow's page (Run workflow) rather than wait for the schedule."
      gh api "$issues" -f title="$title" -f body="$body" --jq .html_url
    fi
    ;;
  success)
    if [ -n "$number" ]; then
      gh api "$issues/$number/comments" -f body="This run passed: $run" --jq .html_url
      gh api -X PATCH "$issues/$number" -f state=closed -f state_reason=completed --jq .html_url
    fi
    ;;
  *)
    echo "usage: failure-issue.sh failure|success" >&2
    exit 2
    ;;
esac
