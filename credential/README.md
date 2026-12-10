# Cargo Credential Packages

Modified for Wafer: retain the shared credential library and built-in platform
backends used by reference Cargo. The standalone 1Password executable is omitted;
external credential providers remain configurable through the shared engine.

This directory contains Cargo packages for handling storage of tokens in a
secure manner.

`cargo-credential` is a generic library to assist writing a credential
process. The other directories contain implementations that integrate with
specific credential systems.
