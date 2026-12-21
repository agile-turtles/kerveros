// SPDX-License-Identifier: GPL-3.0-or-later
import { useEffect, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { open as open_url } from "@tauri-apps/plugin-shell";
import {
  Shield,
  Database,
  User,
  Eye,
  EyeOff,
  ArrowRight,
  ArrowLeft,
  FolderOpen,
  CheckCircle,
  ExternalLink,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardFooter,
  CardHeader,
} from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { api, type SavedConfig } from "@/lib/tauri";
import { friendly_error } from "@/lib/file-helpers";
import { score_passphrase } from "@/lib/passphrase";
import {
  PROVIDERS,
  provider_from_endpoint,
  type ProviderId,
} from "@/lib/providers";
import { check_passphrase_breached } from "@/lib/hibp";

interface BucketSetupProps {
  onConnected: () => void;
  /** Saved settings after a failed auto-connect: they fill the wizard. */
  saved?: SavedConfig | null;
  /** Why the auto-connect failed (raw). Shown friendly, with Retry. */
  autoConnectError?: string | null;
  /** A note over the wizard, for example a passphrase missing on this computer. */
  notice?: string | null;
  onRetry?: () => Promise<void>;
}

type Step = "storage" | "security" | "profile";
const STEPS: Step[] = ["storage", "security", "profile"];

function StepIndicator({ current }: { current: Step }) {
  const steps = [
    { key: "storage" as const, label: "Storage", icon: Database },
    { key: "security" as const, label: "Security", icon: Shield },
    { key: "profile" as const, label: "Profile", icon: User },
  ];
  const currentIdx = STEPS.indexOf(current);

  return (
    <div className="flex items-center justify-center gap-2 mb-6">
      {steps.map((s, i) => {
        const done = i < currentIdx;
        const active = i === currentIdx;
        const Icon = s.icon;
        return (
          <div key={s.key} className="flex items-center gap-2">
            {i > 0 && (
              <div
                className={`h-px w-8 transition-colors ${
                  done ? "bg-primary" : "bg-border"
                }`}
              />
            )}
            <div className="flex items-center gap-1.5">
              <div
                className={`flex h-7 w-7 items-center justify-center rounded-full text-xs transition-colors ${
                  active
                    ? "bg-primary text-primary-foreground"
                    : done
                      ? "bg-primary/20 text-primary"
                      : "bg-muted text-muted-foreground"
                }`}
              >
                <Icon className="h-3.5 w-3.5" />
              </div>
              <span
                className={`text-xs font-medium hidden sm:inline ${
                  active ? "text-foreground" : "text-muted-foreground"
                }`}
              >
                {s.label}
              </span>
            </div>
          </div>
        );
      })}
    </div>
  );
}

function PassphraseStrength({ passphrase }: { passphrase: string }) {
  if (!passphrase) return null;
  const { score, label, color_class } = score_passphrase(passphrase);
  return (
    <div className="flex items-center gap-2">
      <div className="flex gap-1 flex-1">
        {[1, 2, 3].map((level) => (
          <div
            key={level}
            className={`h-1.5 flex-1 rounded-full transition-colors ${
              level <= score ? color_class : "bg-muted"
            }`}
          />
        ))}
      </div>
      <span className="text-xs text-muted-foreground">{label}</span>
    </div>
  );
}

function FieldHint({ children }: { children: React.ReactNode }) {
  return (
    <p className="text-xs text-muted-foreground leading-relaxed">{children}</p>
  );
}

export function BucketSetup({
  onConnected,
  saved,
  autoConnectError,
  notice,
  onRetry,
}: BucketSetupProps) {
  const [step, setStep] = useState<Step>("storage");
  const [provider, setProvider] = useState<ProviderId | null>(null);
  const [endpoint, setEndpoint] = useState(saved?.endpoint ?? "");
  const [bucket, setBucket] = useState(saved?.bucket ?? "");
  const [accessKey, setAccessKey] = useState(saved?.access_key ?? "");
  const [secretKey, setSecretKey] = useState(saved?.secret_key ?? "");
  const [retrying, setRetrying] = useState(false);
  const [showSecretKey, setShowSecretKey] = useState(false);
  const [passphrase, setPassphrase] = useState("");
  const [showPassphrase, setShowPassphrase] = useState(false);
  const [breachCount, setBreachCount] = useState<number | null | undefined>(
    undefined,
  );
  // The passphrase the breach check last answered for, and a running check.
  const [breachCheckedFor, setBreachCheckedFor] = useState<string | null>(null);
  const [checkingBreach, setCheckingBreach] = useState(false);
  const breachAbortRef = useRef<AbortController | null>(null);
  const [displayName, setDisplayName] = useState(saved?.display_name ?? "");
  const [region, setRegion] = useState(saved?.region || "auto");
  const [workspaceDir, setWorkspaceDir] = useState(saved?.workspace_dir ?? "");
  const [inviteCode, setInviteCode] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [connectionTested, setConnectionTested] = useState(false);
  const [testingConnection, setTestingConnection] = useState(false);
  // Each connection test takes a number. An edit of the fields takes a new
  // one, so a result for values that changed meanwhile is dropped.
  const testSeqRef = useRef(0);

  const currentIdx = STEPS.indexOf(step);

  const storageFieldsFilled =
    endpoint.trim() !== "" &&
    bucket.trim() !== "" &&
    accessKey.trim() !== "" &&
    secretKey.trim() !== "";

  // Reset connection test when storage credentials change
  useEffect(() => {
    testSeqRef.current++;
    setConnectionTested(false);
    setTestingConnection(false);
    setError(null);
  }, [endpoint, bucket, accessKey, secretKey, region]);

  // The breach check runs once, on Continue (see goNext). A new passphrase
  // drops the old answer and stops a check still running.
  useEffect(() => {
    breachAbortRef.current?.abort();
    setBreachCount(undefined);
    setBreachCheckedFor(null);
    setCheckingBreach(false);
  }, [passphrase]);

  // Keep the provider chip in sync if the user pastes/edits the endpoint manually.
  useEffect(() => {
    if (!endpoint) return;
    const detected = provider_from_endpoint(endpoint);
    setProvider((p) => p ?? detected);
  }, [endpoint]);

  function pickProvider(id: ProviderId) {
    const p = PROVIDERS.find((x) => x.id === id);
    if (!p) return;
    setProvider(id);
    if (p.endpoint) setEndpoint(p.endpoint);
    if (p.region) setRegion(p.region);
  }

  async function handleApplyInvite() {
    setError(null);
    try {
      const parsed = await api.parseInvite(inviteCode.trim());
      setEndpoint(parsed.endpoint);
      setBucket(parsed.bucket);
      setAccessKey(parsed.access_key);
      setSecretKey(parsed.secret_key);
      setRegion(parsed.region);
      setInviteCode("");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  /** Provider hints first, then the app's plain message for the error. */
  function friendly_test_error(raw: string): string {
    const msg = raw.toLowerCase();
    if (msg.includes("nosuchbucket") || msg.includes("not found")) {
      return "Bucket not found. Double-check the bucket name and that you've created it on your provider.";
    }
    if (
      msg.includes("invalidaccesskey") ||
      msg.includes("signaturedoesnotmatch") ||
      msg.includes("forbidden")
    ) {
      return "Storage credentials look invalid. Re-paste the access key and secret key — they are case-sensitive.";
    }
    if (msg.includes("dns") || msg.includes("getaddrinfo")) {
      return "Could not resolve the endpoint. Check the endpoint URL and your internet connection.";
    }
    if (msg.includes("timeout") || msg.includes("timed out")) {
      return "Connection timed out. Check your network or your provider's status page.";
    }
    if (msg.includes("certificate") || msg.includes("ssl")) {
      return "TLS/certificate error. Double-check the endpoint URL.";
    }
    return friendly_error(raw);
  }

  async function handleTestConnection() {
    const seq = ++testSeqRef.current;
    const current = () => seq === testSeqRef.current;
    setError(null);
    setTestingConnection(true);
    try {
      const warning = await api.testConnection({
        endpoint,
        bucket,
        access_key: accessKey,
        secret_key: secretKey,
        region,
      });
      if (!current()) return;
      setConnectionTested(true);
      if (warning) setError(warning);
    } catch (err) {
      if (!current()) return;
      setConnectionTested(false);
      const raw = err instanceof Error ? err.message : String(err);
      setError(friendly_test_error(raw));
    } finally {
      if (current()) setTestingConnection(false);
    }
  }

  function canAdvance(): boolean {
    if (step === "storage") {
      return connectionTested;
    }
    if (step === "security") {
      // Require at least "Fair" strength (score >= 2) to proceed
      return score_passphrase(passphrase).score >= 2;
    }
    return displayName.trim() !== "";
  }

  async function goNext() {
    if (step === "security" && breachCheckedFor !== passphrase) {
      // One request: the first 5 hex characters of the passphrase's SHA-1.
      // A breached passphrase stops here once; "Continue anyway" goes on.
      breachAbortRef.current?.abort();
      const ctrl = new AbortController();
      breachAbortRef.current = ctrl;
      setCheckingBreach(true);
      const count = await check_passphrase_breached(passphrase, ctrl.signal);
      if (ctrl.signal.aborted) return;
      setCheckingBreach(false);
      setBreachCount(count);
      setBreachCheckedFor(passphrase);
      if (typeof count === "number" && count > 0) return;
    }
    if (currentIdx < STEPS.length - 1) {
      setError(null);
      setStep(STEPS[currentIdx + 1]);
    }
  }

  function goBack() {
    // Back stops a running breach check, so its answer cannot move the
    // wizard forward again.
    breachAbortRef.current?.abort();
    setCheckingBreach(false);
    if (currentIdx > 0) {
      setError(null);
      setStep(STEPS[currentIdx - 1]);
    }
  }

  async function handleBrowseWorkspace() {
    const selected = await open({
      directory: true,
      title: "Choose workspace folder",
    });
    if (selected) setWorkspaceDir(selected);
  }

  async function handleConnect() {
    setError(null);
    setLoading(true);

    try {
      await api.setupBucket({
        endpoint,
        bucket,
        access_key: accessKey,
        secret_key: secretKey,
        passphrase,
        display_name: displayName,
        region,
        // This computer's lock defaults from Settings stay; a first setup
        // starts with a timed 2-hour lock.
        default_lock_type: saved?.default_lock_type ?? "timed",
        default_ttl_hours: saved?.default_ttl_hours ?? 2,
        workspace_dir: workspaceDir || undefined,
      });
      onConnected();
    } catch (err) {
      setError(friendly_error(err));
    } finally {
      setLoading(false);
    }
  }

  async function handleRetry() {
    if (!onRetry) return;
    setRetrying(true);
    try {
      await onRetry();
    } finally {
      setRetrying(false);
    }
  }

  return (
    <div className="flex min-h-screen items-center justify-center p-4 bg-gradient-to-b from-background to-secondary/30">
      <div className="w-full max-w-lg">
        {/* Logo & tagline */}
        <div className="text-center mb-6">
          <div className="inline-flex items-center justify-center w-14 h-14 rounded-2xl bg-primary text-primary-foreground text-2xl font-bold mb-3">
            K
          </div>
          <h1 className="text-xl font-semibold tracking-tight">Kerveros</h1>
          <p className="text-sm text-muted-foreground mt-1">
            Encrypted file collaboration for your team
          </p>
        </div>

        <StepIndicator current={step} />

        {notice && !autoConnectError && (
          <div
            role="status"
            className="mb-4 rounded-lg border bg-muted/50 px-3 py-2 text-sm text-muted-foreground"
          >
            {notice}
          </div>
        )}

        {autoConnectError && (
          <div
            role="alert"
            className="mb-4 flex items-start gap-3 rounded-lg border border-destructive/50 bg-destructive/10 px-3 py-2 text-sm text-destructive"
          >
            <p className="flex-1">
              Could not connect to your saved workspace:{" "}
              {friendly_error(autoConnectError)} Your settings are filled in
              below.
            </p>
            {onRetry && (
              <Button
                size="sm"
                variant="outline"
                onClick={() => void handleRetry()}
                disabled={retrying}
              >
                {retrying ? "Retrying…" : "Retry"}
              </Button>
            )}
          </div>
        )}

        <Card className="shadow-lg">
          <CardHeader className="pb-2">
            {step === "storage" && (
              <>
                <h2 className="text-lg font-semibold">Connect your storage</h2>
                <p className="text-sm text-muted-foreground">
                  Kerveros stores encrypted files in your own S3-compatible
                  bucket. You stay in control of your data.
                </p>
              </>
            )}
            {step === "security" && (
              <>
                <h2 className="text-lg font-semibold">Set up encryption</h2>
                <p className="text-sm text-muted-foreground">
                  All files are encrypted before they leave your machine. Share
                  this passphrase with teammates so they can decrypt files.
                </p>
              </>
            )}
            {step === "profile" && (
              <>
                <h2 className="text-lg font-semibold">Almost there</h2>
                <p className="text-sm text-muted-foreground">
                  Tell your team who you are, and choose where checked-out files
                  are saved.
                </p>
              </>
            )}
          </CardHeader>

          <CardContent className="flex flex-col gap-4 pt-4">
            {/* Step 1: Storage */}
            {step === "storage" && (
              <>
                <div className="flex flex-col gap-2">
                  <Label>Pick your storage provider</Label>
                  <div className="grid grid-cols-2 gap-2">
                    {PROVIDERS.map((p) => {
                      const active = provider === p.id;
                      return (
                        <div
                          key={p.id}
                          className={`flex flex-col rounded-lg border p-3 transition-colors hover:border-primary ${
                            active
                              ? "border-primary bg-primary/5"
                              : "border-border"
                          }`}
                        >
                          <button
                            type="button"
                            onClick={() => pickProvider(p.id)}
                            className="text-left"
                          >
                            <div className="flex items-center justify-between">
                              <span className="font-medium text-sm">
                                {p.name}
                              </span>
                              {p.recommended && (
                                <span className="text-[10px] uppercase tracking-wide text-primary">
                                  Recommended
                                </span>
                              )}
                            </div>
                            {p.free_tier && (
                              <p className="text-[11px] text-muted-foreground mt-1">
                                {p.free_tier}
                              </p>
                            )}
                          </button>
                          {p.signup_url && (
                            <button
                              type="button"
                              onClick={() => void open_url(p.signup_url)}
                              className="text-[11px] text-muted-foreground hover:text-foreground inline-flex items-center gap-1 mt-1 self-start"
                            >
                              Sign up <ExternalLink className="size-3" />
                            </button>
                          )}
                        </div>
                      );
                    })}
                  </div>
                </div>

                <div className="relative">
                  <div className="absolute inset-0 flex items-center">
                    <span className="w-full border-t" />
                  </div>
                  <div className="relative flex justify-center text-xs uppercase">
                    <span className="bg-card px-2 text-muted-foreground">
                      or paste an invite
                    </span>
                  </div>
                </div>

                <div className="flex flex-col gap-1.5">
                  <Label htmlFor="inviteCode">Have an invite code?</Label>
                  <div className="flex gap-2">
                    <Input
                      id="inviteCode"
                      placeholder="Paste kerv:... invite code"
                      value={inviteCode}
                      onChange={(e) => setInviteCode(e.target.value)}
                      autoCorrect="off"
                      autoCapitalize="off"
                      spellCheck={false}
                      className="flex-1 font-mono text-xs"
                    />
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      disabled={!inviteCode.trim().startsWith("kerv:")}
                      onClick={() => void handleApplyInvite()}
                    >
                      Apply
                    </Button>
                  </div>
                  <FieldHint>
                    Your teammate can share an invite code from their Kerveros
                    app. Otherwise complete the fields below.
                  </FieldHint>
                </div>

                <div className="flex flex-col gap-1.5">
                  <Label htmlFor="endpoint">Endpoint URL</Label>
                  <Input
                    id="endpoint"
                    placeholder="https://fly.storage.tigris.dev"
                    value={endpoint}
                    onChange={(e) => setEndpoint(e.target.value)}
                    autoCorrect="off"
                    autoCapitalize="off"
                    spellCheck={false}
                  />
                  <FieldHint>
                    Your S3-compatible storage endpoint — Tigris, Backblaze B2,
                    MinIO, AWS, etc.
                  </FieldHint>
                </div>

                <div className="flex flex-col gap-1.5">
                  <Label htmlFor="bucket">Bucket name</Label>
                  <Input
                    id="bucket"
                    placeholder="my-team-files"
                    value={bucket}
                    onChange={(e) => setBucket(e.target.value)}
                    autoCorrect="off"
                    autoCapitalize="off"
                    spellCheck={false}
                  />
                </div>

                <div className="flex flex-col gap-1.5">
                  <Label htmlFor="region">Region</Label>
                  <Input
                    id="region"
                    value={region}
                    onChange={(e) => setRegion(e.target.value)}
                    autoCorrect="off"
                    autoCapitalize="off"
                    spellCheck={false}
                  />
                  <FieldHint>
                    Usually &quot;auto&quot; works. Check your storage provider
                    if unsure.
                  </FieldHint>
                </div>

                <div className="flex flex-col gap-1.5">
                  <Label htmlFor="accessKey">Access key</Label>
                  <Input
                    id="accessKey"
                    value={accessKey}
                    onChange={(e) => setAccessKey(e.target.value)}
                    autoCorrect="off"
                    autoCapitalize="off"
                    spellCheck={false}
                    className="font-mono text-sm"
                  />
                  {provider === "aws" && (
                    <FieldHint>
                      Tip: create a dedicated IAM user for Kerveros with only{" "}
                      <code>s3:*</code> on this bucket. Don&rsquo;t use your
                      root account access key.
                    </FieldHint>
                  )}
                </div>

                <div className="flex flex-col gap-1.5">
                  <Label htmlFor="secretKey">Secret key</Label>
                  <div className="relative">
                    <Input
                      id="secretKey"
                      type={showSecretKey ? "text" : "password"}
                      value={secretKey}
                      onChange={(e) => setSecretKey(e.target.value)}
                      autoCorrect="off"
                      autoCapitalize="off"
                      spellCheck={false}
                      className="font-mono text-sm pr-10"
                    />
                    <button
                      type="button"
                      aria-label={
                        showSecretKey ? "Hide secret key" : "Show secret key"
                      }
                      onClick={() => setShowSecretKey(!showSecretKey)}
                      className="absolute right-2 top-1/2 -translate-y-1/2 text-muted-foreground hover:text-foreground transition-colors"
                    >
                      {showSecretKey ? (
                        <EyeOff className="h-4 w-4" />
                      ) : (
                        <Eye className="h-4 w-4" />
                      )}
                    </button>
                  </div>
                </div>

                {connectionTested && (
                  <>
                    <div className="flex items-center gap-2 rounded-lg bg-green-500/10 border border-green-500/30 px-3 py-2 text-sm text-green-700 dark:text-green-400">
                      <CheckCircle className="h-4 w-4 shrink-0" />
                      Connected successfully
                    </div>
                    <FieldHint>
                      Quick check: in your provider&rsquo;s console, confirm
                      this bucket is
                      <strong> not public-read</strong>. Kerveros encrypts file
                      contents, but a public bucket lets anyone enumerate object
                      names &mdash; and the provider you gave us may show the
                      bucket name as a hint.
                    </FieldHint>
                  </>
                )}
              </>
            )}

            {/* Step 2: Security */}
            {step === "security" && (
              <>
                <div className="flex flex-col gap-1.5">
                  <Label htmlFor="passphrase">Encryption passphrase</Label>
                  <div className="relative">
                    <Input
                      id="passphrase"
                      type={showPassphrase ? "text" : "password"}
                      value={passphrase}
                      onChange={(e) => setPassphrase(e.target.value)}
                      autoCorrect="off"
                      autoCapitalize="off"
                      spellCheck={false}
                      className="pr-10"
                    />
                    <button
                      type="button"
                      aria-label={
                        showPassphrase ? "Hide passphrase" : "Show passphrase"
                      }
                      onClick={() => setShowPassphrase(!showPassphrase)}
                      className="absolute right-2 top-1/2 -translate-y-1/2 text-muted-foreground hover:text-foreground transition-colors"
                    >
                      {showPassphrase ? (
                        <EyeOff className="h-4 w-4" />
                      ) : (
                        <Eye className="h-4 w-4" />
                      )}
                    </button>
                  </div>
                  <PassphraseStrength passphrase={passphrase} />
                  {typeof breachCount === "number" && breachCount > 0 && (
                    <div className="rounded-lg border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive">
                      <strong>Found in known data breaches</strong> (
                      {breachCount.toLocaleString()} times). Pick a different
                      passphrase &mdash; this one isn&rsquo;t secret anymore. If
                      your team already uses it, continue and change it together
                      soon.
                    </div>
                  )}
                  <FieldHint>
                    When you continue, Kerveros checks the passphrase against
                    the Have I Been Pwned breach list (api.pwnedpasswords.com).
                    Only the first 5 characters of its SHA-1 hash leave this
                    computer, never the passphrase.
                  </FieldHint>
                </div>

                <div className="rounded-lg bg-secondary/50 border border-border px-4 py-3 text-sm text-muted-foreground space-y-2">
                  <p className="font-medium text-foreground">
                    How encryption works
                  </p>
                  <ul className="list-disc list-inside space-y-1 text-xs">
                    <li>
                      Your passphrase derives a 256-bit key using Argon2id
                    </li>
                    <li>
                      Every file is encrypted with XChaCha20-Poly1305 before
                      upload
                    </li>
                    <li>
                      File contents and file names are encrypted before they
                      reach the bucket
                    </li>
                    <li>
                      Lock records are not encrypted: they show your display
                      name, lock times and any reason given for breaking a lock
                    </li>
                    <li>All teammates use the same passphrase to decrypt</li>
                  </ul>
                  <p className="text-xs font-medium text-destructive/80">
                    If you lose this passphrase, your files cannot be recovered.
                  </p>
                </div>
              </>
            )}

            {/* Step 3: Profile */}
            {step === "profile" && (
              <>
                <div className="flex flex-col gap-1.5">
                  <Label htmlFor="displayName">Your name</Label>
                  <Input
                    id="displayName"
                    placeholder="Dr. Papadopoulos"
                    value={displayName}
                    onChange={(e) => setDisplayName(e.target.value)}
                    autoCorrect="off"
                    autoCapitalize="off"
                    spellCheck={false}
                  />
                  <FieldHint>
                    Shown to teammates when you check out a file for editing.
                  </FieldHint>
                </div>

                <div className="flex flex-col gap-1.5">
                  <Label>Workspace folder</Label>
                  <FieldHint>
                    Files you check out will be saved here for editing. Defaults
                    to ~/Kerveros
                  </FieldHint>
                  <div className="flex gap-2">
                    <Input
                      value={workspaceDir}
                      readOnly
                      placeholder="~/Kerveros"
                      className="flex-1"
                    />
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={() => void handleBrowseWorkspace()}
                    >
                      <FolderOpen className="h-4 w-4 mr-1" />
                      Browse
                    </Button>
                  </div>
                </div>
              </>
            )}

            {error && (
              <div className="rounded-lg border border-destructive/50 bg-destructive/10 px-3 py-2 text-sm text-destructive">
                {error}
              </div>
            )}
          </CardContent>

          <CardFooter className="flex gap-2">
            {currentIdx > 0 && (
              <Button
                type="button"
                variant="outline"
                onClick={goBack}
                disabled={loading}
              >
                <ArrowLeft className="h-4 w-4 mr-1" />
                Back
              </Button>
            )}
            <div className="flex-1" />
            {step === "storage" ? (
              <>
                {!connectionTested && (
                  <Button
                    type="button"
                    variant="outline"
                    onClick={() => void handleTestConnection()}
                    disabled={!storageFieldsFilled || testingConnection}
                  >
                    {testingConnection ? "Testing..." : "Test Connection"}
                  </Button>
                )}
                <Button
                  type="button"
                  onClick={() => void goNext()}
                  disabled={!connectionTested}
                >
                  Continue
                  <ArrowRight className="h-4 w-4 ml-1" />
                </Button>
              </>
            ) : step !== "profile" ? (
              <Button
                type="button"
                onClick={() => void goNext()}
                disabled={!canAdvance() || checkingBreach}
              >
                {checkingBreach
                  ? "Checking…"
                  : breachCheckedFor === passphrase &&
                      typeof breachCount === "number" &&
                      breachCount > 0
                    ? "Continue anyway"
                    : "Continue"}
                <ArrowRight className="h-4 w-4 ml-1" />
              </Button>
            ) : (
              <Button
                type="button"
                onClick={() => void handleConnect()}
                disabled={!canAdvance() || loading}
              >
                {loading ? "Connecting..." : "Connect"}
                {!loading && <ArrowRight className="h-4 w-4 ml-1" />}
              </Button>
            )}
          </CardFooter>
        </Card>

        <p className="text-center text-xs text-muted-foreground mt-4">
          Your storage keys are saved on this computer. Kerveros uses them only
          to sign requests to your storage provider, and puts them in invite
          codes you create.
        </p>
      </div>
    </div>
  );
}
