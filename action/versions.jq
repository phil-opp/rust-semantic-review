# The comment's note on new package versions, as Markdown, from counts.jq's
# numbers; empty if there are none. On some projects a new version triggers
# a release once the PR is merged, so the comment names them, as the page
# does at the top of its overview. The packages that take the workspace's
# version share one line.
#
# The comment-only action reads the list from an artifact of a run on the
# PR's code, so all of it is reduced to what such a list needs: package
# names keep the characters Cargo allows in them, versions those of a
# SemVer version, and both are shown as code.
def count: if type == "number" and . >= 0 and . == floor then . else error("not a count") end;
def code($allowed): if type == "string" then .[:100] | gsub("[^\($allowed)]"; "") else "" end
  | if . == "" then "`?`" else "`\(.)`" end;
def name: code("A-Za-z0-9_-");
def version: code("A-Za-z0-9.+-");
def versions: "\(.base | version) → \(.head | version)";
(. // {}) | (.versions_total // 0 | count) as $n
| if $n == 0 then empty else
    ((.versions // []) | if type == "array" then . else [] end
     | map(select(type == "object"))) as $list
    | ($list | map(select(.workspace == true)) | group_by([.base, .head])) as $groups
    | "**⚑ New version** of \($n) \(if $n == 1 then "package" else "packages" end), which may trigger a release when the PR is merged:\n"
    + ([($groups[] | "- workspace version \(.[0] | versions) for \(map(.package | name) | join(", "))"),
        ($list[] | select(.workspace != true) | "- \(.package | name) \(versions)")]
       | join("\n"))
    + (if $n > ($list | length) then "\n- and \($n - ($list | length)) more on the page." else "" end)
  end
