// SPDX-License-Identifier: GPL-3.0-or-later
/**
 * Storage provider catalog. Each entry seeds the storage form with sensible
 * defaults and links to a free-tier signup page. Keep `id="custom"` last so
 * users only fall through to manual entry after seeing the curated options.
 */

export type ProviderId = "tigris" | "b2" | "aws" | "minio" | "custom";

export interface Provider {
  id: ProviderId;
  name: string;
  endpoint: string;
  region: string;
  signup_url: string;
  free_tier?: string;
  recommended?: boolean;
  bucket_hint: string;
}

export const PROVIDERS: Provider[] = [
  {
    id: "tigris",
    name: "Tigris",
    endpoint: "https://fly.storage.tigris.dev",
    region: "auto",
    signup_url: "https://www.tigrisdata.com",
    free_tier: "5 GB free, no credit card",
    recommended: true,
    bucket_hint: "lowercase, hyphens — e.g. team-files",
  },
  {
    id: "b2",
    name: "Backblaze B2",
    endpoint: "https://s3.us-east-005.backblazeb2.com",
    region: "us-east-005",
    signup_url: "https://www.backblaze.com/b2/sign-up.html",
    free_tier: "10 GB free",
    bucket_hint: "globally unique, lowercase",
  },
  {
    id: "aws",
    name: "Amazon S3",
    endpoint: "https://s3.us-east-1.amazonaws.com",
    region: "us-east-1",
    signup_url: "https://aws.amazon.com/s3",
    free_tier: "5 GB free for 12 months",
    bucket_hint: "globally unique, lowercase",
  },
  {
    id: "minio",
    name: "Self-hosted MinIO",
    endpoint: "http://localhost:9000",
    region: "us-east-1",
    signup_url: "https://min.io/download",
    free_tier: "Open source",
    bucket_hint: "any name you create on your server",
  },
  {
    id: "custom",
    name: "Other S3-compatible",
    endpoint: "",
    region: "auto",
    signup_url: "",
    bucket_hint: "set by your provider",
  },
];

export function provider_from_endpoint(endpoint: string): ProviderId {
  const e = endpoint.toLowerCase();
  if (e.includes("tigris")) return "tigris";
  if (e.includes("backblazeb2")) return "b2";
  if (e.includes("amazonaws")) return "aws";
  return "custom";
}
