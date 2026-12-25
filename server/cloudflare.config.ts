import { bindings, defineConfig } from "cf/config";
import * as entrypoint from "./src/index.ts" with { type: "cf-worker" };
import { BUCKET_NAME } from "./bucket.ts";

export default defineConfig({
	accountId: "a260151514fa9633d604579489d76338",
	worker: {
		name: "fly-code",
		compatibilityDate: "2026-12-17",
		entrypoint,
		domains: ["flycode.chillcrab.com"],
		workersDev: false,
		previewUrls: false,
		assets: {
			htmlHandling: "auto-trailing-slash",
			notFoundHandling: "404-page",
			runWorkerFirst: ["/api/v1/archives/*"],
		},
		observability: {
			enabled: true,
			logs: { enabled: true, headSamplingRate: 0.1 },
			traces: { enabled: true, headSamplingRate: 0.01 },
		},
		env: {
			ARCHIVES: bindings.r2({ name: BUCKET_NAME }),
		},
	},
});
