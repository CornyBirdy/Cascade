# __NAME__

A package for [Cascade](https://github.com/CornyBirdy/Cascade), made from
the `__KIND__` template.

## Try it

```
cascade-pkg dev       # runs it against a pretend Cascade in this terminal
cascade-pkg link      # loads this folder into Cascade (Developer mode)
cargo build           # Cascade restarts a linked package after each build
```

## Ship it

```
cascade-pkg check     # what Cascade's Install would say
cascade-pkg pack      # dist\__ID__.zip
```

Install the zip with Settings > Cascade > Packages > From a file…, or push
a tag like `v0.1.0` and the release workflow attaches it to a GitHub
release; then anyone can paste `__REPO__` into the Packages page to install
it, and Update finds new versions.

The SDK guide: https://github.com/CornyBirdy/Cascade/blob/beta/docs/sdk.md
