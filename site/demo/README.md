# Browser demo (single file)

`template.html` is the page; `scripts/build-demo.sh` embeds the compiled WebAssembly and writes **`dist/demo/index.html`**, one self-contained file of about 257 KB. Nothing else needs to be uploaded.

## Build
```sh
rustup target add wasm32-unknown-unknown      # once
./scripts/build-demo.sh                        # prints the file size and its SHA-256
```
The script also runs a parity check (needs `node`): the browser build must give the command line's report byte for byte, or the build fails.

## Put it on a website
1. **Upload `index.html`** to any static host (Netlify, Cloudflare Pages, GitHub Pages, an S3 bucket, or your web server). Give it its own path, for example `https://demo.example.com/xray/`.
2. **Link to it** from your page, or **embed it**:
   ```html
   <iframe src="https://demo.example.com/xray/" title="Maximo X-ray" width="100%" height="900"
           style="border:0" sandbox="allow-scripts allow-downloads"></iframe>
   ```
   Do not paste the file's contents into a page builder: the page's security policy is a `<meta>` tag that only works when the file is served as its own document.
3. **Do not publish it widely yet.** ADR eng-0015 keeps distribution private until counsel has reviewed the evaluation notice, and compiled code in a public page is distribution. Until then use an unlisted address or put the host behind a login. The page is marked `noindex` and says "Evaluation build".

## What a visitor can verify
Press "Prove it": the page tries a network request and the browser refuses it, because the policy is `default-src 'none'; connect-src 'none'`. The browser's developer tools (Network tab) show no traffic while a report is produced.

## Limits
Tested in headless Firefox only. Very large login logs are handed to the module a few bytes per call; unmeasured beyond tens of megabytes.
