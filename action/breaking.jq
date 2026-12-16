# The comment's list of breaking changes, as Markdown, from counts.jq's
# numbers, the page's URL (`--arg url`) and its artifact's id (`--arg id`,
# may be empty); empty if there are none. Changes with the same reason are
# one entry: the reason once, then their links, folded if there are more
# than three. The five largest groups are shown, the others folded. Each item links to it on the page
# (`#~<artifact id>/overview/item/<id>`, which opens its row on the overview;
# the artifact's id is for the page's permalinks).
#
# The comment-only action reads the list from an artifact of a run on the
# PR's code, so all of it is reduced to what such a list needs: the ids are
# only used encoded in the link, and the texts keep a few characters only,
# none that make a link, mention, reference or markup. Code (in backticks)
# stays code, and may keep `#` (as in `#[non_exhaustive]`): GitHub makes no
# reference of it inside a code span.
def count: if type == "number" and . >= 0 and . == floor then . else error("not a count") end;
def str: if type == "string" then .[:300] else "" end;
def code: gsub("[^A-Za-z0-9_:<>,&'*()!?=+ .#\\[\\]-]"; "") | if . == "" then "" else "`\(.)`" end;
def plain: gsub("[^A-Za-z0-9 ,;:'()-]"; "");
# Text with code in backticks, e.g. "variant `B` added".
def text: str | [splits("`")] | to_entries
  | map(if .key % 2 == 1 then .value | code else .value | plain end) | join("");
def plural($n; $kind):
  if $n == 1 then $kind
  else {fn: "functions", method: "methods", mod: "modules", const: "consts", type: "types",
        static: "statics", macro: "macros", variant: "variants"}[$kind] // "\($kind)s" end;
["mod", "struct", "enum", "union", "trait", "fn", "method", "const", "static", "type", "macro", "variant"] as $kinds
| (if ($id // "") | test("^[0-9]+$") then "~\($id)" else "" end) as $artifact
| (. // {}) | (.breaking_total // 0 | count) as $n
| if $n == 0 then empty else
    ((.breaking // []) | if type == "array" then .[:100] else [] end
     | map(select(type == "object" and (.path | type) == "string"))) as $list
    # An entry: its kind, if a known one and not said already, and its
    # path, linked to the item.
    | def entry($kind):
        (if $kind and (.kind | IN($kinds[])) then "\(.kind) " else "" end)
        + (if (.item | type) == "string" and $url != ""
           # No brackets or parentheses in a link's text.
           then "[\(.path | str | gsub("[\\[\\]()]"; "") | code)](\($url)#\($artifact)/overview/item/\(.item[:300] | @uri))"
           else .path | str | code end);
    # The same reason once, with the changes it applies to: the largest
    # groups first, otherwise in the page's order.
    ($list | to_entries | map(.value + {at: .key, why: (.value.why | text)})
     | group_by(.why) | sort_by(-length, .[0].at)) as $groups
    # A group as a list item: a single change with its link and reason,
    # several by their number and kind with the reason, and their links
    # below, folded if there are many.
    | def group:
        (.[0].why | if . == "" then "" else ": \(.)" end) as $why
        | (map(.kind) | unique) as $k
        | (($k | length) == 1 and ($k[0] | IN($kinds[]))) as $same
        | if length == 1 then "- " + (.[0] | entry(true)) + $why
          else
            (map("  - " + entry($same | not)) | join("\n")) as $items
            | "- \(length) \(if $same then plural(length; $k[0]) else "changes" end)\($why)\n"
              + if length <= 3 then $items
                else "  <details><summary>Show all \(length)</summary>\n\n\($items)\n\n  </details>"
                end
          end;
    "**⚠ \($n) breaking \(if $n == 1 then "change" else "changes" end)** to the public API, by Cargo's SemVer rules:\n\n"
    + ($groups[:5] | map(group) | join("\n"))
    + (if ($groups | length) > 5
       then "\n\n<details><summary>\(($groups | length) - 5) more kinds of breaking change</summary>\n\n"
         + ($groups[5:] | map(group) | join("\n")) + "\n\n</details>"
       else "" end)
    + (if $n > ($list | length) then "\n\nAnd \($n - ($list | length)) more on the page." else "" end)
  end
