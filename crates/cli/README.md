# Cli

## Testing

You can test your changes to the `cli` crate by first building the main flycode binary:

```
cargo build -p flycode
```

And then building and running the `cli` crate with the following parameters:

```
 cargo run -p cli -- --flycode ./target/debug/flycode.exe
```
