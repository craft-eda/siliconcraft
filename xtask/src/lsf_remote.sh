# Runs a command with the shared remote cache of mbx, inside the dev shell of a batch job:
# `lsf-remote <settings file> <command>...` (`xtask/src/lsf.rs` puts this text in the job script).
#
# The settings file is private to the user and outside the repository. It sets MBX_REMOTE_URL,
# MBX_REMOTE_NAMESPACE, MBX_REMOTE_S3_ENDPOINT, AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY, and
# SC_REMOTE_PIN_CERT when the endpoint has a certificate that mbx refuses: then a local tunnel
# accepts exactly that certificate, and mbx talks to the tunnel. No value of the file reaches the
# log: the output of the command goes through a filter that masks them.
set -u -o pipefail
settings=$1
shift

perm=$(ls -lnd -- "$settings" 2>/dev/null)
if [ "${perm:4:6}" != "------" ]; then
  echo "lsf: remote cache: the file of sc.lsf.remoteEnv is missing or open to others (chmod 600)" >&2
  exit 1
fi
# Only the file counts: a value of the caller must not fill a gap in it.
unset MBX_REMOTE_URL MBX_REMOTE_NAMESPACE MBX_REMOTE_MODE MBX_REMOTE_S3_ENDPOINT MBX_REMOTE_S3_REGION \
  MBX_REMOTE_S3_FORCE_PATH_STYLE AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN SC_REMOTE_PIN_CERT
set -a
. "$settings"
set +a
for name in MBX_REMOTE_URL MBX_REMOTE_NAMESPACE MBX_REMOTE_S3_ENDPOINT AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY; do
  if [ -z "${!name:-}" ]; then
    echo "lsf: remote cache: the file of sc.lsf.remoteEnv sets no $name" >&2
    exit 1
  fi
done
# mbx writes to a remote only from the CI systems it knows, unless this is set.
export MBX_REMOTE_TRUST_WRITES=true

bucket=${MBX_REMOTE_URL#*://}
bucket=${bucket%%/*}
host=${MBX_REMOTE_S3_ENDPOINT#*://}
host=${host%%/*}

# The sed program that masks the settings. It is read from a pipe, so no value is an argument
# that other users of the host could see.
mask() {
  local value
  for value in "$AWS_SECRET_ACCESS_KEY" "$AWS_ACCESS_KEY_ID" "${host%:*}" "$bucket"; do
    printf 's/%s/<masked>/g\n' "$(printf '%s' "$value" | sed 's/[][\.*^$/]/\\&/g')"
  done
}

answers() {
  curl -s --noproxy "$1" -m 5 -o /dev/null "$2"
}

tunnel=
# Starts the tunnel on a free port and points mbx at it.
open_tunnel() {
  local port address
  case $host in *:*) address=$host ;; *) address=$host:443 ;; esac
  for _ in 1 2 3 4 5; do
    port=$((20000 + RANDOM % 12000))
    stunnel -fd 0 >/dev/null 2>&1 <<CONF &
foreground = yes
pid =
[remote]
client = yes
accept = 127.0.0.1:$port
connect = $address
CAfile = $SC_REMOTE_PIN_CERT
verifyPeer = yes
CONF
    tunnel=$!
    for _ in 1 2 3 4 5 6 7 8 9 10; do
      sleep 0.2
      # A tunnel that ended (the port is taken) must not be mistaken for the owner of the port.
      kill -0 "$tunnel" 2>/dev/null || break
      if answers '*' "http://127.0.0.1:$port"; then
        export MBX_REMOTE_S3_ENDPOINT=http://127.0.0.1:$port MBX_REMOTE_S3_FORCE_PATH_STYLE=true
        export NO_PROXY="127.0.0.1${NO_PROXY:+,$NO_PROXY}"
        export no_proxy=$NO_PROXY
        return 0
      fi
    done
    close_tunnel
  done
  return 1
}

close_tunnel() {
  [ -n "$tunnel" ] || return 0
  kill "$tunnel" 2>/dev/null
  wait "$tunnel" 2>/dev/null
  tunnel=
}

main() (
  # LSF keeps a job open while any process of it runs.
  trap close_tunnel EXIT
  if if [ -n "${SC_REMOTE_PIN_CERT:-}" ]; then open_tunnel; else answers '' "$MBX_REMOTE_S3_ENDPOINT"; fi; then
    echo "lsf: remote cache on"
  else
    echo "lsf: remote cache off: it does not answer; the build uses the store of this host only"
    unset MBX_REMOTE_URL
  fi
  "$@"
)

main "$@" 2>&1 | sed -u -f <(mask)
exit "${PIPESTATUS[0]}"
