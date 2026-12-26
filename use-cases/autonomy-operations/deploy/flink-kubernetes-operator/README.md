# Apache Flink Kubernetes Operator

The local Helm chart packages the official Apache Flink Kubernetes Operator 1.13.0 dependency and its CRDs. The `operator` values configure the image, namespace watch list, RBAC, CPU and memory, JVM sizing, security context, health probes, and reconciliation intervals.

From this directory, install the operator for a specific namespace:

```sh
helm upgrade --install flink-operator ./helm --namespace troubleshooting --create-namespace \
  --set 'operator.watchNamespaces[0]=troubleshooting'
```

The E2E scenario uses its own release namespace for the watch list. The operator uses an image preloaded in Colima and runs one replica. Admission webhooks can be enabled with `operator.webhook.create=true` when cert-manager is available. [Apache Flink Operator Helm configuration](https://nightlies.apache.org/flink/flink-kubernetes-operator-docs-release-1.13/docs/operations/helm/)
