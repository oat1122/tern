# Follows /content/*.log of the Colab machine called $1 (view/colab.rs).
# It downloads them over and over instead of tailing them through `colab ssh`:
# a machine takes one ssh at a time, and this one would lock out the terminal
# and the agent at work there. No single quotes in here: it runs as sh -c.
d=$(mktemp -d) || exit 1
trap "rm -rf \"$d\"" EXIT
trap "exit 130" INT TERM HUP
quiet=
while :; do
  if ! colab sessions >"$d/.sessions" 2>/dev/null; then sleep 5; continue; fi
  if ! grep -Fq "[$1]" "$d/.sessions"; then echo "$1 is shut down"; exit 0; fi
  colab ls -s "$1" /content 2>/dev/null </dev/null | grep -E "^[A-Za-z0-9_][A-Za-z0-9_.-]*\.log$" >"$d/.names"
  if [ ! -s "$d/.names" ] && [ -z "$quiet" ]; then echo "No /content/*.log on $1 yet"; quiet=1; fi
  while read -r f; do
    colab download -s "$1" "/content/$f" "$d/.new" >/dev/null 2>&1 </dev/null || continue
    now=$(($(wc -c <"$d/.new")))
    if [ -e "$d/$f" ]; then was=$(($(wc -c <"$d/$f"))); else was=-1; fi
    if [ "$now" -ne "$was" ]; then
      if [ "$f" != "$last" ]; then printf "\n==> %s <==\n" "$f"; last=$f; fi
      if [ "$was" -lt 0 ] || [ "$now" -lt "$was" ]; then tail -n 200 "$d/.new"; else tail -c "+$((was + 1))" "$d/.new"; fi
    fi
    mv "$d/.new" "$d/$f"
  done <"$d/.names"
  sleep 3
done
