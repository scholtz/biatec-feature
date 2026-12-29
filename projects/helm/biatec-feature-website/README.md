# Biatec Feature: website

The static website [feature.biatec.io](https://feature.biatec.io) with the documentation. You do not need it to run Biatec Feature: install the charts `biatec-feature` and `biatec-feature-edge`.

```sh
helm install biatec-feature-website oci://ghcr.io/scholtz/biatec-feature/charts/biatec-feature-website \
  --set ingress.enabled=true,ingress.host=features.example.com,ingress.tlsSecret=website-tls
```

Biatec Feature is open source and free on your own servers. If you like it, please [sponsor it on GitHub](https://github.com/sponsors/scholtz).
