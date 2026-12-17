"""Controller-side validation of public Iroh endpoint IDs."""

import re

from nacl.bindings import crypto_core_ed25519_is_valid_point


def relay_endpoint_list(value):
    return (
        isinstance(value, list)
        and bool(value)
        and all(
            isinstance(endpoint, str)
            and re.fullmatch("[0-9a-f]{64}", endpoint)
            and crypto_core_ed25519_is_valid_point(bytes.fromhex(endpoint))
            for endpoint in value
        )
        and len(set(value)) == len(value)
    )


class TestModule:
    def tests(self):
        return {"relay_endpoint_list": relay_endpoint_list}
