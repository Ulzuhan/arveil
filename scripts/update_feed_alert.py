"""Keep one GitHub issue open while the public update announcement needs attention.

Called by .github/workflows/update-feed.yml after its daily check. The issue is
commented only when the state changes: a daily comment ends up ignored. Nothing
the website answered is quoted, because it is not trusted input.
"""
import argparse
import json
import re
import subprocess
import sys

LABEL = "update-feed"
TITLE = "Renew the signed update announcement"
GUIDE = "docs/CLIENT_RELEASES.md#renew-the-offer-for-an-existing-build"
STATES = {
    "early": "The announcement that offers updates to installed clients expires soon.",
    "failed": "The daily check of the public update announcement failed: it expires within days, "
              "has already expired, or cannot be read. Clients may not be offered updates.",
}


def gh(*args):
    return subprocess.run(["gh", *args], check=True, text=True, stdout=subprocess.PIPE).stdout


def state(verified, early):
    """What the check found, or None when it says nothing about the announcement."""
    if verified == "failure":
        return "failed"
    if verified != "success":  # Cancelled or skipped.
        return None
    return "ok" if early == "success" else "early"


def body(repo, found, run):
    return (f"{STATES[found]}\n\nRenew it on the signing machine: [procedure](https://github.com/{repo}/blob/main/{GUIDE}). "
            f"This issue closes by itself once the check passes.\n\nLast change: {run}\n\n<!-- state: {found} -->\n")


def alert(repo, found, run):
    listed = json.loads(gh("issue", "list", "--repo", repo, "--label", LABEL, "--state", "open",
                           "--json", "number,body", "--limit", "20"))
    issue = min(listed, key=lambda i: i["number"], default=None)
    if found == "ok":
        for item in listed:
            gh("issue", "close", str(item["number"]), "--repo", repo, "--comment",
               f"The announcement is valid again: {run}")
        return
    if issue is None:
        gh("label", "create", LABEL, "--repo", repo, "--force", "--color", "D93F0B",
           "--description", "The signed update announcement needs attention")
        gh("issue", "create", "--repo", repo, "--title", TITLE, "--label", LABEL, "--body", body(repo, found, run))
        return
    previous = re.search(r"<!-- state: (\w+) -->", issue["body"] or "")
    if previous and previous[1] == found:
        return
    number = str(issue["number"])
    gh("issue", "edit", number, "--repo", repo, "--body", body(repo, found, run))
    gh("issue", "comment", number, "--repo", repo, "--body", f"{STATES[found]}\n\n{run}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", required=True)
    parser.add_argument("--verified", required=True, help="result of the job that checks the announcement")
    parser.add_argument("--early", default="", help="outcome of its step with the early threshold")
    parser.add_argument("--run", required=True, help="URL of this workflow run")
    args = parser.parse_args()
    found = state(args.verified, args.early)
    if found is None:
        print("The check did not finish; the issue is left as it is.")
        return
    alert(args.repo, found, args.run)
    print(f"Announcement state: {found}.")


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        sys.exit(f"gh {' '.join(error.cmd[1:3])} failed.")
