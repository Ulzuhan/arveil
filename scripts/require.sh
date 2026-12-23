# Sourced by the acceptance scripts.
#
# need <tool> <what is skipped>: true if the tool is available. If not, it says
# which check is skipped and returns false; with ARVEIL_REQUIRE_TOOLS=1, as in
# CI, it ends the script, so that nothing is skipped unnoticed.
need() {
  # The docker command is of no use without a running daemon.
  if [ "$1" = docker ]; then
    docker info > /dev/null 2>&1 && return
  else
    command -v "$1" > /dev/null && return
  fi
  if [ "${ARVEIL_REQUIRE_TOOLS:-}" = 1 ]; then
    echo "FAIL: $1 not available, needed for: $2"
    exit 1
  fi
  echo "$1 not available, skipped: $2"
  return 1
}
