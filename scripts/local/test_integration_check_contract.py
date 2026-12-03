#!/usr/bin/env python3
import json
import unittest

from common import ROOT, ROUTINE_ENDPOINTS
from testing import INTEGRATION_CHECK_PROBES


class IntegrationCheckContractTests(unittest.TestCase):
    def test_read_only_probes_exist_in_api_catalogue_and_routine_allowlist(self):
        catalogue_path = ROOT / "scripts" / "api" / "catalogue.json"
        catalogue = json.loads(catalogue_path.read_text())

        self.assertTrue(INTEGRATION_CHECK_PROBES)
        for service, endpoint in INTEGRATION_CHECK_PROBES:
            with self.subTest(service=service, endpoint=endpoint):
                self.assertIn(endpoint, catalogue.get(service, {}))
                self.assertIn(endpoint, ROUTINE_ENDPOINTS.get(service, set()))


if __name__ == "__main__":
    unittest.main()
