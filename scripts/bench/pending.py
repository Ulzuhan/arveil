"""Scenarios that describe what must happen and do not pass yet."""
import functools
import unittest


class Unmet(AssertionError):
    """The final check of a scenario: everything before it worked."""


class Scenario(unittest.TestCase):
    """A test whose last word is `expect`.

    `expect` is what the scenario is about. Whatever comes before it (starting
    the relay, enrolling, sending) is preparation, and a failure there is a
    fault of the bench or of something else, never the expected one.
    """

    def expect(self, condition, message):
        if not condition:
            raise Unmet(message)


def pending(reason):
    """Mark a scenario that still fails, with what is missing.

    Only an unmet `expect` counts as the expected failure. The test is an
    error if anything before it fails, and also if the scenario passes: the
    change that makes it pass removes the mark. The mark is for reliability
    only. A scenario that shows how to misuse Arveil arrives with its fix.
    """
    if not isinstance(reason, str) or not reason:
        raise TypeError("pending needs the reason: @pending(\"what is missing\")")

    def mark(test):
        @functools.wraps(test)
        def run(self):
            self.subTest = _no_parts
            try:
                test(self)
            except Unmet as unmet:
                raise Unmet(f"{unmet} (pending: {reason})") from None
            except KeyboardInterrupt:
                raise
            except BaseException as error:  # a skip and an exit are too
                # unittest would take any exception here for the expected one.
                # From a cleanup it is an error, whatever the mark says.
                self.addCleanup(_not_the_expected_failure, error)

        return unittest.expectedFailure(run)

    return mark


def _no_parts(*_, **__):
    # unittest would count each part apart, out of reach of the mark.
    raise TypeError("a marked scenario has a single final check: leave subTest out")


def _not_the_expected_failure(error):
    raise RuntimeError(f"failed before the final check: {error}") from error
