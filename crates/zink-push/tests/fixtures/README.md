# Test fixtures

`service-account.json` has the shape of a Google service-account key file.
Its RSA key was generated for these tests and belongs to no Google project:
it signs requests that only the in-process fake in `tests/common` ever sees.
A real service-account key must never be committed.
