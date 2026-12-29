"""Run with python -B -m unittest discover -s tools -p test_check_seiza.py."""

from copy import deepcopy
from unittest import TestCase

from check_seiza import REQUIRED, differences, guard_revision


class CheckSeiza(TestCase):
    def setUp(self):
        self.capture = [
            {"name": name, "version": "1.2.3", "source": "registry", "checksum": "abc"}
            for name in sorted(REQUIRED | {"seiza-core"})
        ]
        self.guard = deepcopy(self.capture)

    def test_matching_with_guard_extras(self):
        self.guard.append({"name": "seiza-extra", "version": "1.0.0"})
        self.assertEqual(list(differences(self.capture, self.guard)), [])

    def test_mismatches(self):
        for key in ("version", "source", "checksum"):
            with self.subTest(key=key):
                guard = deepcopy(self.guard)
                guard[0][key] = "changed"
                [error] = differences(self.capture, guard)
                self.assertIn(f"seiza {key} differs", error)

    def test_required_and_transitive_packages(self):
        self.capture.pop(0)
        self.guard = [p for p in self.guard if p["name"] != "seiza-core"]
        self.assertEqual(list(differences(self.capture, self.guard)), [
            "seiza missing from Capture", "seiza-core missing from Guard",
        ])

    def test_two_versions(self):
        for packages in (self.capture, self.guard):
            packages.append(dict(packages[0], version="0.9.0"))
        errors = list(differences(self.capture, self.guard))
        self.assertEqual(len(errors), 2)
        self.assertTrue(all("duplicated" in e and "0.9.0" in e for e in errors))

    def test_exact_revision_only(self):
        sha = "c" * 40
        url = "git+https://github.com/theatrus/psf-guard"
        package = {"name": "psf-guard-director-core", "source": f"{url}?rev={sha}#{sha}"}
        self.assertEqual(guard_revision([package]), sha)
        for query in ("branch=main", "rev=main", f"rev={'a' * 40}"):
            with self.subTest(query=query), self.assertRaises(ValueError):
                guard_revision([dict(package, source=f"{url}?{query}#{sha}")])
        for packages in ([], [package, package]):
            with self.assertRaises(ValueError):
                guard_revision(packages)
