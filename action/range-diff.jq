# The range diff's one-line summary from the tool's counts (`range-diff:`
# on its stdout), e.g. "1 commit changed, 1 new, 2 unchanged". The
# comment-only action reads the counts from an artifact of a run on the
# PR's code, so anything but the expected types is refused.
def count: if type == "number" and . >= 0 and . == floor then . else error("not a count") end;
[(.changed | count | [., "changed"]),
 (.new | count | [., "new"]),
 (.dropped | count | [., "dropped"]),
 (.unchanged | count | [., "unchanged"])]
| map(select(.[0] > 0))
| if length == 0 then "no commits"
  # A plain rebase: nothing in the range diff to read.
  elif length == 1 and .[0][1] == "unchanged" then
    if .[0][0] == 1 then "its 1 commit unchanged" else "all \(.[0][0]) commits unchanged" end
  else
    # The noun goes with the first number: "1 commit changed".
    (.[0] | "\(.[0]) \(if .[0] == 1 then "commit" else "commits" end) \(.[1])")
    + (.[1:] | map(", \(.[0]) \(.[1])") | join(""))
  end
