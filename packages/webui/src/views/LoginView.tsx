import {
  HkAuthCard,
  HkLoginFlow,
  HkStatusBar,
  hkCentralAuthMarkSrc,
  hkCentralAuthName,
  hkIsSameOriginPath,
  hkProviderLabelIsId,
  isKnownOAuthErrorCode,
  oauthErrorText,
  useToast,
  type HkLoginChannel,
} from "@celestia-island/hikari";
import { KeyRound } from "lucide-vue-next";
import { appVersionLabel } from "@/lib/versionLabel";
import { computed, h, defineComponent, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute, useRouter } from "vue-router";

import * as api from "@/api";
import { ApiError } from "@/api/client";
import { useEngineHealth } from "@/composables/useEngineHealth";
import { useAuthStore } from "@/stores/auth";
import type { AccountMethods, LoginMethods } from "@/types";
import { makeErrorText } from "@/composables/errorText";
import { verifyLadder } from "@/composables/verifyLadder";

import "./LoginView.scss";

/** The open-sign-in channel every deployment has, whatever the password
 *  switch says: the account-first funnel starts by collecting a name, and
 *  that name is the raw material for BOTH proofs (the password and the
 *  linked providers), so the funnel must exist before either does. */
const ACCOUNT_CHANNEL = "account";

/** The provider type that rides its own segment, not a row: the family's
 *  central sign-in (auth.cw's "组织登录" counterpart). It only qualifies
 *  when the descriptor holds EXACTLY one of it — two of them have no
 *  principled winner, so both fall back to the ordinary lanes. */
const PEER_PROVIDER_TYPE = "builtin:erp";

/**
 * The sign-in face: the family's ACCOUNT-FIRST ladder, in two steps.
 *
 * Step 1 (`account`) collects a user name only; step 2 (`verify`) proves
 * the account in place — the password, when the account carries one. A
 * linked provider is NOT a step-2 path: taking a provider starts its
 * OAuth flow straight from step 1 (a full-page navigation — the flow
 * plants its state cookie and redirects, which a fetch cannot carry
 * through), so a visitor bound to a provider signs in from the segment
 * group without typing a name.
 *
 * Everything visual is hikari's `HkLoginFlow`; this file owns only the
 * ladder state and the wiring.
 *
 * ## Why the name is collected before the factor list
 *
 * The classic card asks for the password first, which is wrong the moment
 * an account has no password: an OAuth-only user had to guess that a
 * provider row was the way in. Asking the name first makes the account's
 * real options visible before any credential is typed — and the server
 * answers unknown names exactly like password accounts (see
 * `auth::account_factors`), so this costs no enumeration privacy.
 *
 * ## The lanes are PEERS, not a form with alternatives under it
 *
 *  - the account funnel, present while the login policy keeps the
 *    password lane on (`policy.password`, missing policy fails open) —
 *    a `password:false` deployment renders ONLY its provider segments,
 *    because the funnel's password arm is a guaranteed 403 there;
 *  - one SSO segment per enabled provider, on BOTH switch states: hikari
 *    dropped the rows-under-the-card syntax, so the segment group is the
 *    only provider surface left;
 *  - the Celestia ID peer segment when exactly one `builtin:erp` provider
 *    is configured — the family's stand-alone central sign-in for someone
 *    who has not typed an account name yet.
 *
 * The segment group renders only for two or more channels (hikari's own
 * rule: a lone dead segment reads as a broken switch).
 */
export default defineComponent({
  name: "LoginView",
  setup() {
    const { t } = useI18n();
    const toast = useToast();

    const errorText = makeErrorText(t);
    const router = useRouter();
    const route = useRoute();
    const auth = useAuthStore();

    const methods = ref<LoginMethods | null>(null);
    /** The account's factors, fetched on the first submit. */
    const account = ref<AccountMethods | null>(null);
    /** Whether the name went into `account` (false = the probe is still
     *  in flight). The name is ALSO the authorisation for the password
     *  proof: see `onVerify`. */
    const probed = ref(false);
    const { health } = useEngineHealth();
    const appVersion: string = appVersionLabel();
    const channel = ref("");
    const loading = ref(false);
    /** The in-flight state of the step-1 probe, separate from the password
     *  submit: the two ride different buttons. */
    const probing = ref(false);

    /** Provider marks are loose-typed by the family (a brand SVG or <img>);
     * 0721 ships no brand assets, so every SSO row rides the same neutral
     * key mark and the LABEL names the destination. The central identity
     * peer is the exception: it carries the family's own built-in mark. */
    function providerIcon() {
      return h(KeyRound, { size: 16 });
    }

    /** The central identity peer's mark: the built-in 16×16 data-URI
     *  image, not the neutral key glyph. */
    function peerIcon() {
      return h("img", { src: hkCentralAuthMarkSrc, width: 16, height: 16, alt: "" });
    }

    /** The peer's button label: the operator's own display_name wins, but
     *  when it has degenerated to the registry id (the server-side
     *  convention for "unnamed" — and `renderable_rows` drops truly empty
     *  names, so id-as-name is the degenerate form that reaches us), the
     *  family's built-in name fills in. The built-in name belongs to the
     *  central identity platform ONLY: a non-peer provider that degenerates
     *  keeps its (server-guaranteed non-empty) display_name. */
    function peerButtonLabel(): string {
      const peer = peerProvider.value;
      return peer && hkProviderLabelIsId(peer.id, peer.display_name)
        ? hkCentralAuthName()
        : peer?.display_name ?? "";
    }

    const peerProvider = computed(() => {
      const candidates = providers.value.filter((provider) => provider.type === PEER_PROVIDER_TYPE);
      // Singular by construction: with TWO erp providers neither owns the
      // "Celestia ID" tab (the tabs fall back to the generic copy, the
      // ordinal disambiguates).
      return candidates.length === 1 ? candidates[0] : undefined;
    });

    /** The descriptor's providers. Read through a plain getter (not a
     *  cached computed) so `channels` always sees the current array. */
    const providers = computed(() => methods.value?.providers ?? []);

    /** Whether the deployment still offers the local password card. The
     *  policy field is the server's own word; a MISSING policy fails open
     *  to `true` so an older payload keeps today's shape. When it is
     *  `false`, the account funnel is not rendered at all: every
     *  password-less deployment (`res.celestia.world` ships
     *  `password:false, mode:federated`, and the server 403s the password
     *  arm anyway) must not be handed a tab whose only exit is a 403. */
    const passwordOffered = computed(() => methods.value?.policy?.password ?? true);

    const channels = computed<HkLoginChannel[]>(() => {
      const offered = providers.value;
      const peer = peerProvider.value;
      // By KEY, never by object identity: `offered` holds fresh copies,
      // so `provider !== peer` would be true for every entry and the peer
      // would appear twice.
      const others = offered.filter((provider) => provider.id !== peer?.id);
      const list: HkLoginChannel[] = [];

      // The account funnel is conditional on the policy switch: with the
      // password lane off, the channels are the provider segments (and the
      // peer) alone, and the funnel's probe/verify ladder is unreachable
      // (its code stays below — the descriptors still drive it if the
      // policy ever flips mid-session).
      if (passwordOffered.value) {
        list.push({
          key: ACCOUNT_CHANNEL,
          mode: "credentials" as const,
          label: t("common.auth.accountChannel"),
          title: t("common.auth.title"),
          subtitle: t("common.auth.subtitle"),
          usernameType: "text",
          usernameAutocomplete: "username",
          // Account-first: the opening card must NOT ask for a password
          // (hikari's own default since the MFA redesign). The password is
          // proven on the verify step as the factor the card can prove.
          passwordField: false,
          submitLabel: t("common.auth.submit"),
        });
      }

      // Every enabled provider is its own segment, on BOTH switch states:
      // there is no rows-under-the-card lane any more, so the segment
      // group is the only provider surface. Their tabs stay panel copy —
      // never the server's display_name — but a tab that repeats is a
      // dead switch, so when the same panel copy would appear more than
      // once the panel disambiguates with its own ordinal ("Single
      // sign-on · 1"), not with remote text.
      const repeated = others.length > 1;
      others.forEach((provider, index) => {
        list.push({
          key: provider.id,
          mode: "sso" as const,
          label: repeated
            ? `${t("common.auth.ssoChannel")} · ${index + 1}`
            : t("common.auth.ssoChannel"),
          title: t("common.auth.title"),
          subtitle: t("common.auth.subtitle"),
          icon: providerIcon(),
          buttonLabel: provider.display_name,
        });
      });

      if (peer) {
        list.push({
          key: peer.id,
          mode: "sso" as const,
          // Panel copy, never the server's display_name (locked copy rule).
          label: t("common.auth.celestiaChannel"),
          title: t("common.auth.title"),
          subtitle: t("common.auth.subtitle"),
          icon: peerIcon(),
          buttonLabel: peerButtonLabel(),
        });
      }

      return list;
    });

    /** The empty-state guard: with the funnel off, an SSO-only deployment
     *  that has lost its providers (and its peer) has literally nothing
     *  to render — the honest dead state replaces the card. */
    const hasChannels = computed(() => channels.value.length > 0);

    /** Step 2 is the ladder's answer, not a host-side guess: the card
     *  moves to the verify step only once an account's factors are known.
     *  Unreachable while the policy keeps the password lane off (no
     *  account channel is rendered to probe from), but kept: the policy
     *  can flip mid-session and the ladder code is stateless of it. */
    const step = computed<"account" | "verify">(() =>
      probed.value && channel.value === ACCOUNT_CHANNEL ? "verify" : "account",
    );

    const ladder = computed(() =>
      account.value
        ? verifyLadder(account.value)
        : { provePassword: false, methods: [] },
    );

    /** The verify card's factor list. ONE `password` at most: it is the
     *  only factor the card can prove in place, so announcing it twice
     *  would be a duplicate picker entry. */
    const verifyFactors = computed<string[]>(() =>
      ladder.value.provePassword ? ["password"] : [],
    );

    /** What the page is verifying — the verify card's subtitle input. */
    const accountName = ref("");

    function reset() {
      account.value = null;
      probed.value = false;
      accountName.value = "";
    }

    /** Where a provider sign-in comes back to: the address the SPA router
     *  bounced the visitor from (`/login?redirect=<path>`), while it is a
     *  same-origin path. The password lane hands the same query to
     *  `router.push` (see `completeSignIn`); a provider leaves the page
     *  entirely and comes back from the identity provider, so its return
     *  address can only be carried by the SERVER — the start route parks it
     *  on the attempt and the callback lands on it. `hkIsSameOriginPath` is
     *  the family's predicate (kirino's rule, same on both sides): a foreign
     *  URL is never forwarded, not even encoded. */
    function returnTo(): string | null {
      const redirect = route.query.redirect;
      return typeof redirect === "string" && hkIsSameOriginPath(redirect) ? redirect : null;
    }

    function signInWith(providerId: string): void {
      // The descriptor is the contract: the server publishes each method's
      // `href` (built from its own route constant), so the entry path is
      // never re-derived here — a client that spelled the path itself is
      // how the callback kept its version segment. The fallback names the
      // canonical unversioned route for a payload without the policy
      // document (the login-less default above, or an older server).
      const published = methods.value?.policy?.methods.find(
        (method) => method.kind === "oauth" && method.id === providerId,
      );
      const entry = published
        ? published.href
        : `/api/auth/oauth/${encodeURIComponent(providerId)}`;
      const back = returnTo();
      // Encoded ONCE here, decoded once by the server. An older server
      // that does not know the parameter ignores it and lands on `/`.
      window.location.href = back ? `${entry}?return_to=${encodeURIComponent(back)}` : entry;
    }

    function reportSignInFailure(err: unknown): void {
      // The family feedback contract: transient attempt feedback is a
      // toast, never DOM inserted beside the card.
      toast.error(
        err instanceof ApiError && err.status === 403
          ? t("common.auth.passwordDisabled")
          : err instanceof ApiError && err.status === 401
            ? t("common.auth.failed")
            : signInErrorText(err),
      );
    }

    /** The fallback sentence for a failure this view has no dedicated copy
     *  for (a 429 from the login limiter, a 5xx, a transport error).
     *
     *  ## Why `oauthErrorText` is consulted only via `isKnownOAuthErrorCode`
     *
     *  The 2026-12-04 family ruling is that a raw code must never reach the
     *  screen: the wire vocabulary is mapped through hikari's RFC 6749 /
     *  OIDC / family-handoff table (`oauthErrorText`) instead.
     *
     *  0721's server, though, does NOT speak that vocabulary. Its OAuth
     *  callback is SERVER-side (`packages/server/src/oauth.rs::callback`):
     *  a failed exchange answers 4xx/5xx JSON whose `error` is kirino's
     *  prose (`CallbackProblem`'s display text — "provider refused the
     *  sign-in: access_denied", "unknown or already used state"), and it
     *  never 302s back to the SPA with an `?error=` / `?oauth_error=` code.
     *  The password lane answers "invalid credentials" / "token expired".
     *  So the overwhelming majority of strings arriving here are MESSAGES,
     *  not codes.
     *
     *  Feeding a message to `oauthErrorText` would be a regression, not a
     *  fix: it does not know the value, so it renders the generic sentence
     *  with the message in brackets — `Unknown sign-in error (invalid
     *  credentials)` — which reads worse than the message alone and
     *  contradicts the fail-open rule (keep the code, but keep it
     *  DIAGNOSABLE, not promoted to "an error occurred").
     *
     *  Hence the gate: a value that IS one of the known protocol codes is
     *  mapped to its readable sentence; anything else falls through to
     *  `errorText` (never empty, so a real failure never renders as an
     *  untouched page). That satisfies the ruling exactly where it can
     *  apply and does not manufacture a worse sentence where it cannot.
     *  Should the server later emit real protocol codes on this lane, they
     *  are picked up with no further change here. */
    function signInErrorText(err: unknown): string {
      if (typeof err === "string" && isKnownOAuthErrorCode(err)) {
        return oauthErrorText(err);
      }
      if (err instanceof ApiError && isKnownOAuthErrorCode(err.message)) {
        return oauthErrorText(err.message);
      }
      return errorText(err);
    }

    /** Step 1 → step 2: ask the server which factors this account has. */
    async function probeAccount(username: string): Promise<void> {
      probing.value = true;
      try {
        account.value = await api.accountMethods(username);
        accountName.value = username;
        probed.value = true;
      } catch (err) {
        // The ladder is unavailable; say so once and stay on step 1 (the
        // name is still in the field, so a retry costs nothing).
        toast.error(signInErrorText(err));
      } finally {
        probing.value = false;
      }
    }

    async function onAccountSubmit(
      submitted: string,
      username: string,
      password: string,
    ): Promise<void> {
      // A stand-alone provider lane submitted nothing to prove; its own
      // sso-click event carries the navigation.
      if (submitted !== ACCOUNT_CHANNEL) return;
      // Step 2 of the SAME card (a host-side re-entry of the account form
      // while the ladder is open): treat it as a fresh probe.
      reset();
      if (password) {
        // A two-field card would land here with a password already typed;
        // account-first never asks for it on step 1, so this is the "the
        // channel declaration changed underneath us" path.
        await auth
          .login(username, password)
          .then(() => completeSignIn())
          .catch(reportSignInFailure);
        return;
      }
      await probeAccount(username);
    }

    /** Step 2, the in-page proof: the password factor. */
    async function onVerify(_kind: string, proof: string): Promise<void> {
      // The proof is only valid for the account the ladder was opened
      // for — the name is the authorisation for the password submit, so
      // empty it refuses rather than guessing.
      if (!accountName.value) return;
      loading.value = true;
      try {
        await auth.login(accountName.value, proof);
        await completeSignIn();
      } catch (err) {
        reportSignInFailure(err);
      } finally {
        loading.value = false;
      }
    }

    async function completeSignIn(): Promise<void> {
      const redirect = typeof route.query.redirect === "string" ? route.query.redirect : "/";
      await router.push(redirect);
    }

    /** Step 2 → step 1 (hikari's "back" affordance). The typed name is
     *  kept: `accountName` seeds the credentials card so the round trip
     *  costs no retyping. A provider-bound visitor takes the round trip
     *  on purpose: back is how they reach the provider's own segment. */
    function onVerifyBack(): void {
      const keep = accountName.value;
      reset();
      accountName.value = keep;
    }

    function onSsoClick(channelKey: string): void {
      signInWith(channelKey);
    }

    onMounted(() => {
      api
        .loginMethods()
        .then((payload) => {
          methods.value = payload;
          // Seed the first OFFERED channel: the account funnel when the
          // policy keeps it, otherwise the first sso segment (there is no
          // account tab to default to when the password lane is off).
          channel.value = channels.value[0]?.key ?? "";
        })
        .catch(() => {
          // The descriptor is unreachable: render the ladder with the
          // local default — password ON, no providers — rather than a dead
          // page (the server still enforces the switch, and the ladder's
          // own probe reports what the account really has).
          methods.value = {
            password: true,
            providers: [],
            policy: {
              version: 1,
              mode: "local",
              password: true,
              methods: [],
            },
          };
          channel.value = channels.value[0]?.key ?? "";
        });
    });

    return () => (
      <div class="login-face">
        <div class="login-stage">
          <div class="login-panel">
            {hasChannels.value ? (
              <HkLoginFlow
                modelValue={channel.value}
                onUpdate:modelValue={(v: string) => (channel.value = v)}
                channels={channels.value}
                step={step.value}
                loading={loading.value || probing.value}
                logoSrc="/logo.webp"
                title={t("common.auth.title")}
                subtitle={t("common.auth.subtitle")}
                initialUsername={accountName.value}
                verifyFactors={verifyFactors.value}
                verifyAccountName={accountName.value}
                verifyLoading={loading.value}
                onAccount-submit={onAccountSubmit}
                onSso-click={onSsoClick}
                onVerify={onVerify}
                onVerify-back={onVerifyBack}
              />
            ) : methods.value ? (
              // No channels at all: an honest dead state. With the
              // funnel conditional on the policy switch, this now also
              // catches a password-less deployment whose providers (and
              // peer) are all gone — literally nothing left to offer.
              //
              // ## Why HkAuthCard and not HkEmptyState
              //
              // `HkEmptyState` is the CONTENT area's "this list is empty"
              // component (a roster with no rows, a folder with no files:
              // see FilesView / TimelineView / SharedFileView). "This
              // deployment offers no way to sign in" is not an empty list,
              // it is the AUTH FACE's own unavailable state, so expressing
              // it with the content component misplaces it in the family's
              // grammar (2026-12-04 census §3 S0-4).
              //
              // ## Why HkAuthCard and not HkAuthHandoff status="failed"
              //
              // `HkAuthHandoff` is the family's NON-FORM sign-in screen: the
              // relay splash, the callback being exchanged, and the
              // terminal hand-off outcomes. Four reasons this is not one:
              //
              //  1. The host is still ON the sign-in face — the visitor is
              //     at `/login` and has not been handed off anywhere. A
              //     hand-off screen reports the fate of an EXCHANGE; nothing
              //     was exchanged here.
              //  2. The copy is card CONTENT, not a hand-off outcome: it
              //     names what is missing and who can fix it ("an
              //     administrator must enable a provider or password
              //     login"). `failed` carries the generic "Sign-in could not
              //     be completed", which would say nothing actionable.
              //  3. There is no recovery action to offer. `HkAuthHandoff`
              //     defaults `failed` to `["back"]`, and "Back to sign in"
              //     is self-referential on the sign-in page itself (the
              //     affordance would navigate to the page it is already on).
              //  4. Keeping the card means the page keeps ONE visual
              //     grammar across its two states — `HkLoginFlow` and this
              //     fallback are both centred cards with the same logo slot
              //     and width contract, so a deployment that flips the
              //     policy mid-session does not jump between two shells.
              <HkAuthCard
                title={t("common.auth.title")}
                subtitle={t("common.auth.noMethods")}
              >
                {{ logo: () => <img src="/logo.webp" alt="" width={48} height={48} /> }}
              </HkAuthCard>
            ) : null}
          </div>
        </div>

        {/* The family footer strip: panel + engine identity and the health
            light. Sessionless, so the connection state stays idle (a WS
            probe here would hang red forever — no token yet). */}
        <footer class="login-footer">
          {/* standalone=false: the strip is this face's own footer element;
              the default renders its own fixed <footer> and would nest. */}
          <HkStatusBar
            standalone={false}
            version={appVersion}
            engineVersion={health.value?.engineVersion ?? null}
            connectionStatus="idle"
          />
        </footer>
      </div>
    );
  },
});
