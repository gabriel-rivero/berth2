#!/usr/bin/env bash
# Fixed-workload benchmark for the core, so the 161 MB / ~0 % idle budget in
# docs/05-build.md has a repeatable runner instead of a one-off Instruments
# trace.
#
# It starts berth-headless on a private socket, opens N panes and runs one of
# three workloads, then samples the whole process once a second and prints CPU
# and RSS. `--compare ghostty` samples a running Ghostty at the same time; that
# is a different workload in a different app, so compare the idles, not the
# spinners.
#
# Only bash builtins and `ps`/PowerShell are used, because under MSYS a bare
# `sort` or `awk` can resolve to the Windows binaries in PATH.
#
# Usage: scripts/bench.sh [--panes N] [--seconds S] [--set idle|spinners|agents]
#                         [--compare ghostty] [--json]
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
panes=8
seconds=20
workload=spinners
compare=""
json=0

usage() {
    sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit "${1:-2}"
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --panes) panes=${2:?--panes needs a number}; shift 2 ;;
        --seconds) seconds=${2:?--seconds needs a number}; shift 2 ;;
        --set) workload=${2:?--set needs idle, spinners or agents}; shift 2 ;;
        --compare) compare=${2:?--compare needs a program name}; shift 2 ;;
        --json) json=1; shift ;;
        -h|--help) usage 0 ;;
        *) echo "bench: unknown option $1" >&2; usage 2 ;;
    esac
done

case "$workload" in
    idle|spinners|agents) ;;
    *) echo "bench: --set must be idle, spinners or agents" >&2; exit 2 ;;
esac

if [[ -n "${BERTH_CLI:-}" ]]; then
    cli=$BERTH_CLI
elif [[ -x "$root/core/target/release/berth" ]]; then
    cli="$root/core/target/release/berth"
else
    cli=berth
fi
if [[ -n "${BERTH_HEADLESS_BIN:-}" ]]; then
    headless=$BERTH_HEADLESS_BIN
elif [[ -x "$root/core/target/release/berth-headless" ]]; then
    headless="$root/core/target/release/berth-headless"
else
    echo "bench: no berth-headless build; run make headless" >&2
    exit 1
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/berth-bench.XXXXXX")
host_pid=""

cleanup() {
    [[ -n "$host_pid" ]] && kill "$host_pid" 2>/dev/null || true
    rm -rf "$work"
}
trap cleanup EXIT INT TERM

export BERTH_SOCKET_PATH="$work/socket"
# `trusted` is same-user only and needs no token; `off` would deny every method,
# including the ping this script waits on.
"$headless" --socket "$BERTH_SOCKET_PATH" --mode trusted --no-restore \
    --no-workspace >"$work/headless.log" 2>&1 &
host_pid=$!

ready=""
for _ in $(seq 1 50); do
    if "$cli" ping >/dev/null 2>&1; then
        ready=1
        break
    fi
    sleep 0.1
done
if [[ -z "$ready" ]]; then
    cat "$work/headless.log" >&2 || true
    echo "bench: headless shell did not answer" >&2
    exit 1
fi

# One workspace, then `panes - 1` splits of the newest surface, so the tree
# stays shallow and every pane gets a similar cell count.
"$cli" new --name bench >/dev/null
list=("$("$cli" active)")
for i in $(seq 2 "$panes"); do
    last=${list[$((${#list[@]} - 1))]}
    if (( i % 2 == 0 )); then
        id=$("$cli" split "$last" --direction right)
    else
        id=$("$cli" split "$last" --direction down)
    fi
    list+=("$id")
done

# A spinner rewrites one line in place, the cheapest continuous update a TUI
# does. The pane's shell is the platform default, so the command is spelled for
# that shell: posix `while :`, or PowerShell's `while ($true)` invoked from cmd.
case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*)
        # No quotes, `$`, `&`, `|` or redirects: cmd passes it straight
        # through, and PowerShell takes the rest of the line as its script.
        spinner='powershell -NoProfile -Command while(1){Write-Host x;Start-Sleep -Milliseconds 20}'
        ;;
    *)
        spinner="while :; do printf '\\033[2K\\r|/-\\\\ %s' \"\$(date +%s)\"; sleep 0.02; done"
        ;;
esac

# Give the shells a moment to print their first prompt before typing into them.
sleep 0.5
if [[ "$workload" != "idle" ]]; then
    for id in "${list[@]}"; do
        "$cli" send "$id" "$spinner" || true
        "$cli" send-key "$id" enter || true
    done
fi
if [[ "$workload" == "agents" ]]; then
    # The headless shell records OSC 7501 in its screen meta but does not
    # register an agent from it; the GUI does. Register here so the typed agent
    # path (and the working count) is part of the run.
    for id in "${list[@]}"; do
        "$cli" agent-register "$id" --provider custom --name bench >/dev/null || true
        "$cli" agent-set --surface "$id" --state thinking --detail bench >/dev/null || true
    done
fi

compare_pid=""
if [[ -n "$compare" ]]; then
    compare_pid=$(pgrep -i -n -x "$compare" 2>/dev/null || true)
    if [[ -z "$compare_pid" ]]; then
        echo "bench: $compare is not running; skipping the comparison" >&2
    fi
fi

# One sample: "rss_kb cpu_centiseconds", both integers. Cumulative CPU is
# diffed by the caller, so one wall second of CPU is exactly 100 cs of work and
# the delta reads as percent. `pcpu` is a lifetime average and hides a spike.
sample() {
    local pid=$1
    case "$(uname -s)" in
        MINGW*|MSYS*|CYGWIN*)
            # Git Bash reports MSYS pids; PowerShell needs the native one.
            local win_pid=$pid
            if [[ -r "/proc/$pid/winpid" ]]; then
                win_pid=$(cat "/proc/$pid/winpid")
            fi
            powershell.exe -NoProfile -Command \
                "\$p = Get-Process -Id $win_pid -ErrorAction SilentlyContinue; if (\$p) { '{0} {1}' -f [int](\$p.WorkingSet64/1024), [int](\$p.TotalProcessorTime.TotalMilliseconds/10) }" \
                2>/dev/null | tr -d '\r'
            ;;
        *)
            local rss time a b c secs
            rss=$(ps -o rss= -p "$pid" 2>/dev/null | tr -d ' ')
            time=$(ps -o cputime= -p "$pid" 2>/dev/null | tr -d ' ')
            [[ -n "$rss" && -n "$time" ]] || return 0
            IFS=: read -r a b c <<<"$time"
            if [[ -n "${c:-}" ]]; then
                secs=$((10#$a * 3600 + 10#$b * 60 + 10#$c))
            else
                secs=$((10#$a * 60 + 10#$b))
            fi
            echo "$rss $((secs * 100))"
            ;;
    esac
}

# Integer min/median/max, sorted in bash: no `sort` on PATH to fall through to.
stats() {
    local file=$1 values=() i j key n
    while IFS= read -r line; do
        values+=("$line")
    done <"$file"
    n=${#values[@]}
    if (( n == 0 )); then
        echo "0 0 0"
        return
    fi
    for ((i = 1; i < n; i++)); do
        key=${values[i]}
        j=$((i - 1))
        while (( j >= 0 && values[j] > key )); do
            values[j + 1]=${values[j]}
            j=$((j - 1))
        done
        values[j + 1]=$key
    done
    echo "${values[0]} ${values[(n - 1) / 2]} ${values[n - 1]}"
}

cpu_file="$work/cpu"
rss_file="$work/rss"
: >"$cpu_file"
: >"$rss_file"
previous_cpu=""
for _ in $(seq 1 "$seconds"); do
    read -r rss_kb cpu_cs <<<"$(sample "$host_pid" || true)"
    if [[ -n "${rss_kb:-}" ]]; then
        echo "$rss_kb" >>"$rss_file"
    fi
    if [[ -n "$previous_cpu" && -n "${cpu_cs:-}" ]]; then
        echo "$((cpu_cs - previous_cpu))" >>"$cpu_file"
    fi
    [[ -n "${cpu_cs:-}" ]] && previous_cpu=$cpu_cs
    sleep 1
done

read -r cpu_min cpu_med cpu_max <<<"$(stats "$cpu_file")"
read -r _ rss_med rss_max <<<"$(stats "$rss_file")"
rss_peak_mb=$((rss_max / 1024))
rss_med_mb=$((rss_med / 1024))
working=$("$cli" working --json 2>/dev/null | tr -d '\n ')
[[ -n "$working" ]] || working='{}'

if (( json == 1 )); then
    echo "{\"workload\":\"$workload\",\"panes\":$panes,\"seconds\":$seconds,\"cpu_median\":$cpu_med,\"cpu_max\":$cpu_max,\"rss_peak_mb\":$rss_peak_mb,\"working\":$working}"
else
    echo "workload: $workload, $panes panes, ${seconds}s"
    printf 'cpu:  %s%% median, %s%% peak (%s%% min)\n' "$cpu_med" "$cpu_max" "$cpu_min"
    printf 'rss:  %s MB peak, %s MB median\n' "$rss_peak_mb" "$rss_med_mb"
    echo "working: $working"
    if [[ -n "$compare_pid" ]]; then
        read -r c_rss _ <<<"$(sample "$compare_pid" || true)"
        if [[ -n "${c_rss:-}" ]]; then
            printf '%s (whole app, right now): %s MB\n' "$compare" "$((c_rss / 1024))"
        fi
    fi
fi
