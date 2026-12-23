# Biatec Feature: website

The static website [features.biatec.io](https://features.biatec.io) with the documentation. You do not need it to run Biatec Feature: install the charts `biatec-feature` and `biatec-feature-edge`.

```sh
helm install biatec-feature-website oci://ghcr.io/scholtz/biatec-feature/charts/biatec-feature-website \
  --set ingress.enabled=true,ingress.host=features.example.com,ingress.tlsSecret=website-tls
```
