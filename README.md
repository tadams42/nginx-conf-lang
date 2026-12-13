# nginx-conf-lang

Language server, formatter and command-line checks for Nginx configuration files, in one
executable:

```text
nginx-conf lsp                 language server over stdio (what editors start)
nginx-conf fmt [PATH]...       format files, or stdin to stdout
nginx-conf check [PATH]...     report diagnostics, for CI
nginx-conf simulate URL        show which server and location handle a request
```

This is work in progress. `nginx-conf fmt` formats files. `nginx-conf lsp` formats, outlines,
folds and colours a file, completes and documents directive names, follows `include`s to report
correctness errors, and goes to, finds and renames variables, upstreams and named locations.
`nginx-conf check` reports the same diagnostics without an editor, for CI. `simulate` is not
implemented yet. The plans are in [docs/design](docs/design/README.md).

## License

[MIT](LICENSE)
