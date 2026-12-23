"""The alert keeps one issue and speaks only when something changes."""
import json
import unittest
from unittest.mock import patch

import update_feed_alert as feed

REPO = "owner/arveil"


class UpdateFeedAlertTests(unittest.TestCase):
    def setUp(self):
        self.issues, self.calls = [], []
        patcher = patch.object(feed, "gh", side_effect=self.gh)
        patcher.start()
        self.addCleanup(patcher.stop)

    def gh(self, *args):
        def option(name):
            return args[args.index(name) + 1]
        self.calls.append(" ".join(args[:2]))
        if args[:2] == ("issue", "list"):
            return json.dumps([{"number": i["number"], "body": i["body"]} for i in self.issues if i["open"]])
        if args[:2] == ("issue", "create"):
            self.issues.append({"number": len(self.issues) + 1, "body": option("--body"), "open": True, "comments": []})
        elif args[0] == "issue":
            issue = self.issues[int(args[2]) - 1]
            if args[1] == "edit":
                issue["body"] = option("--body")
            else:
                issue["comments"].append(option("--comment" if args[1] == "close" else "--body"))
                issue["open"] = args[1] != "close"
        return ""

    def test_the_check_results_map_to_a_state(self):
        self.assertEqual(feed.state("success", "success"), "ok")
        self.assertEqual(feed.state("success", "failure"), "early")
        self.assertEqual(feed.state("failure", "skipped"), "failed")
        self.assertIsNone(feed.state("cancelled", ""))

    def test_one_issue_follows_the_announcement(self):
        for found in ("ok", "early", "early", "failed", "failed", "ok", "ok"):
            feed.alert(REPO, found, f"https://runs.example/{found}")
        self.assertEqual(len(self.issues), 1)
        issue = self.issues[0]
        self.assertFalse(issue["open"])
        # One comment when it got worse and one when it was solved.
        self.assertEqual([c.rsplit("/", 1)[1] for c in issue["comments"]], ["failed", "ok"])
        self.assertEqual(self.calls.count("issue create"), 1)
        # The next expiry opens a new one.
        feed.alert(REPO, "early", "https://runs.example/later")
        self.assertEqual([i["open"] for i in self.issues], [False, True])


if __name__ == "__main__":
    unittest.main()
