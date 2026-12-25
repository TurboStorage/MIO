// Run with node --import ./scripts/checks/tsResolve.mjs scripts/consumer-fixture.mjs
// Redirect stdout to a private JSON file. Set MAPIO_PROFILE_FIXTURE to its absolute
// path and run cargo test --lib consumer_catalog_preflight -- --ignored.
import { consumerWorkloads } from "../src/benchmarks/consumer/workloads.ts";
import { toConfig } from "../src/benchProfile.ts";
process.stdout.write(JSON.stringify(consumerWorkloads.map(p => toConfig(p, "", p.name))));
