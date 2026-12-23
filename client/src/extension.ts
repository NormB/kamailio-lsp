import * as fs from 'fs';
import * as path from 'path';
import * as vscode from 'vscode';
import {
    DidChangeConfigurationNotification,
    LanguageClient,
    LanguageClientOptions,
    ServerOptions,
} from 'vscode-languageclient/node';

let client: LanguageClient | undefined;
/// The last start or stop asked for.  Each waits for the one before it,
/// so two servers never run at once.
let lifecycle: Promise<void> = Promise.resolve();
/// What the server says it is judging `modparam` names against.
/// Shown only while a Kamailio config is in front of the user: a
/// permanent item would be noise in every other editor.
let catalogueStatus: vscode.StatusBarItem | undefined;
let catalogueText: string | undefined;

const KAMAILIO_LANGUAGE = 'kamailio-cfg';

/// Show the item when the active editor is a Kamailio config and the
/// server has said what it is using; hide it otherwise, and while there
/// is no server.
function refreshCatalogueStatus(): void {
    if (!catalogueStatus) {
        return;
    }
    const active = vscode.window.activeTextEditor;
    const relevant = active?.document?.languageId === KAMAILIO_LANGUAGE;
    if (!relevant || !client) {
        catalogueStatus.hide();
        return;
    }
    // a silenced editor looks like a broken one, so say so
    const on = vscode.workspace
        .getConfiguration('kamailioLsp')
        .get<boolean>('assistance', true);
    if (!on) {
        catalogueStatus.text = '$(circle-slash) Kamailio hints off';
        catalogueStatus.show();
        return;
    }
    if (catalogueText) {
        catalogueStatus.text = `$(book) ${catalogueText}`;
        catalogueStatus.show();
    } else {
        catalogueStatus.hide();
    }
}

/** Resolve the server binary: an explicit non-default setting wins,
 *  then the binary bundled inside platform-specific builds of this
 *  extension, then a PATH lookup. */
function serverCommand(context: vscode.ExtensionContext): string {
    const cfg = vscode.workspace.getConfiguration('kamailioLsp');
    const configured = cfg.get<string>('serverPath', 'kamailio-lsp');
    if (configured && configured !== 'kamailio-lsp') {
        return configured;
    }
    const exe = process.platform === 'win32' ? 'kamailio-lsp.exe' : 'kamailio-lsp';
    const bundled = path.join(context.extensionPath, 'server', exe);
    if (fs.existsSync(bundled)) {
        try {
            fs.chmodSync(bundled, 0o755);
        } catch {
            // read-only extension dir: the mode from the package applies
        }
        return bundled;
    }
    return configured;
}

/** The one place a client is made, with everything it listens for. */
function buildClient(context: vscode.ExtensionContext): LanguageClient {
    const cfg = vscode.workspace.getConfiguration('kamailioLsp');
    const diagnosticsWanted = cfg.get<boolean>('diagnostics.enable', true);
    // Trust gate: 'kamailio -c' dlopens the modules the cfg loads —
    // code execution. In untrusted workspaces diagnostics are forced
    // off regardless of settings; everything else keeps working.
    const kamailioPath =
        vscode.workspace.isTrusted && diagnosticsWanted
            ? cfg.get<string>('kamailioPath', 'kamailio')
            : '';
    const serverOptions: ServerOptions = {
        command: serverCommand(context),
    };
    const clientOptions: LanguageClientOptions = {
        documentSelector: [{ language: 'kamailio-cfg' }],
        initializationOptions: {
            kamailioPath,
            kamailioSrc: cfg.get<string>('kamailioSrc', ''),
            kamailioWiki: cfg.get<string>('kamailioWiki', ''),
            modulesPath: cfg.get<string>('modulesPath', ''),
            checkTimeoutMs: cfg.get<number>('checkTimeoutMs', 10000),
            snippetCompletions: cfg.get<boolean>('completion.snippets', true),
            analyzerDiagnostics: cfg.get<boolean>('diagnostics.analyzer', true),
            codeLensReferences: cfg.get<boolean>('codeLens.references', true),
            inlayHintParameterNames: cfg.get<boolean>('inlayHints.parameterNames', true),
            inlayHintDefineValues: cfg.get<boolean>('inlayHints.defineValues', true),
            assistance: cfg.get<boolean>('assistance', true),
            maxDiagnostics: cfg.get<number>('diagnostics.maxProblems', 100),
            cacheDir: cfg.get<string>('cacheDir', ''),
            // read only at `initialize` on the server side, which is
            // why both are on `restartSettings` below: changing either
            // rebuilds the client, and the new value arrives here
            versionInHints: cfg.get<boolean>('versionInHints', false),
            kamailioVersion: cfg.get<string>('kamailioVersion', ''),
        },
    };
    const built = new LanguageClient(
        'kamailioLsp',
        'Kamailio LSP',
        serverOptions,
        clientOptions,
    );
    // the server names its catalogue once it is settled, and again
    // whenever it changes
    built.onNotification(
        'kamailioLsp/catalogue',
        (p: { describe?: string }) => {
            catalogueText = p?.describe;
            refreshCatalogueStatus();
        },
    );
    return built;
}

/** Give an included fragment the language its root has.
 *
 *  VS Code cannot know that `carrier-routes.cfg` is part of a kamailio
 *  configuration. The extension deliberately does not claim every
 *  `.cfg` — that would hijack unrelated config files — and a fragment
 *  is named whatever its author felt like, so no filename pattern
 *  reaches it. The configuration that includes it does know, and the
 *  server has read it: ask.
 *
 *  Asking is the whole point, so there is no suffix test here either:
 *  a split tree usually names its fragments `.inc`, and requiring
 *  `.cfg` was the same filename guess this exists to avoid. The
 *  server answers from an include graph it has already built, and a
 *  file nothing includes gets `null` and is left alone.
 *
 *  Only files VS Code left as plain text are touched. A file some
 *  other extension has already claimed belongs to that extension, and
 *  taking it would be exactly the hijack this avoids. */
async function associateIfIncluded(doc: vscode.TextDocument): Promise<void> {
    if (!client || doc.uri.scheme !== 'file') {
        return;
    }
    if (doc.languageId !== 'plaintext') {
        return;
    }
    if (!vscode.workspace
        .getConfiguration('kamailioLsp')
        .get<boolean>('associateIncludedFiles', true)) {
        return;
    }
    let root: string | null = null;
    try {
        root = await client.sendRequest<string | null>('kamailio/analysisRoot', {
            uri: doc.uri.toString(),
        });
    } catch {
        // server still starting, or an older one without the request:
        // leaving the file as it is beats guessing
        return;
    }
    if (root) {
        await vscode.languages.setTextDocumentLanguage(doc, 'kamailio-cfg');
    }
}

/** Documents already on screen when the server came up: didOpen has
 *  been and gone for those, so nothing else would ever revisit them. */
function associateOpenDocuments(): void {
    for (const doc of vscode.workspace.textDocuments) {
        void associateIfIncluded(doc);
    }
}

async function stop(): Promise<void> {
    const old = client;
    client = undefined;
    catalogueText = undefined;
    refreshCatalogueStatus();
    try {
        await old?.stop();
    } catch {
        // a client whose server never came up has nothing to stop
    }
}

/** Stop the running server, if any, and start one with the settings as
 *  they are now, unless the extension is disabled. */
function restart(context: vscode.ExtensionContext): Promise<void> {
    lifecycle = lifecycle.then(async () => {
        await stop();
        if (!vscode.workspace
            .getConfiguration('kamailioLsp')
            .get<boolean>('enable', true)) {
            return;
        }
        client = buildClient(context);
        refreshCatalogueStatus();
        try {
            await client.start();
        } catch {
            // the client has shown the error; the next restart tries again
            return;
        }
        associateOpenDocuments();
    });
    return lifecycle;
}

export function activate(context: vscode.ExtensionContext) {
    catalogueStatus = vscode.window.createStatusBarItem(
        vscode.StatusBarAlignment.Right,
        100,
    );
    catalogueStatus.tooltip =
        'The Kamailio release this file\u2019s modparam names are checked against';
    catalogueStatus.command = 'workbench.action.openSettings';
    context.subscriptions.push(catalogueStatus);
    context.subscriptions.push(
        vscode.window.onDidChangeActiveTextEditor(() => refreshCatalogueStatus()),
    );
    void restart(context);
    context.subscriptions.push(
        vscode.workspace.onDidOpenTextDocument((d) => void associateIfIncluded(d)),
    );
    // trust granted later: restart so diagnostics come alive with the
    // configured kamailioPath
    context.subscriptions.push(
        vscode.workspace.onDidGrantWorkspaceTrust(() => void restart(context)),
    );
    // one key turns the popups off and the same key turns them back
    // on; written to the workspace when there is one, so it does not
    // silently change every other project the reader opens
    context.subscriptions.push(
        vscode.commands.registerCommand('kamailioLsp.toggleAssistance', async () => {
            const c = vscode.workspace.getConfiguration('kamailioLsp');
            const target = vscode.workspace.workspaceFolders?.length
                ? vscode.ConfigurationTarget.Workspace
                : vscode.ConfigurationTarget.Global;
            await c.update('assistance', !c.get<boolean>('assistance', true), target);
        }),
    );
    // settings changed: the paths that shape initialization need a
    // restart; the runtime toggles are pushed to the running server
    // via workspace/didChangeConfiguration instead
    const restartSettings = [
        'kamailioLsp.enable',
        'kamailioLsp.serverPath',
        'kamailioLsp.kamailioPath',
        'kamailioLsp.kamailioSrc',
        'kamailioLsp.kamailioWiki',
        'kamailioLsp.kamailioVersion',
        'kamailioLsp.versionInHints',
        'kamailioLsp.modulesPath',
        'kamailioLsp.cacheDir',
        'kamailioLsp.diagnostics.enable',
    ];
    context.subscriptions.push(
        vscode.workspace.onDidChangeConfiguration((e) => {
            if (!e.affectsConfiguration('kamailioLsp')) {
                return;
            }
            refreshCatalogueStatus();
            if (restartSettings.some((s) => e.affectsConfiguration(s))) {
                void restart(context);
                return;
            }
            const cfg = vscode.workspace.getConfiguration('kamailioLsp');
            void client?.sendNotification(
                DidChangeConfigurationNotification.type,
                {
                    settings: {
                        kamailioLsp: {
                            analyzerDiagnostics: cfg.get<boolean>(
                                'diagnostics.analyzer',
                                true,
                            ),
                            snippetCompletions: cfg.get<boolean>(
                                'completion.snippets',
                                true,
                            ),
                            codeLensReferences: cfg.get<boolean>(
                                'codeLens.references',
                                true,
                            ),
                            inlayHintParameterNames: cfg.get<boolean>(
                                'inlayHints.parameterNames',
                                true,
                            ),
                            inlayHintDefineValues: cfg.get<boolean>(
                                'inlayHints.defineValues',
                                true,
                            ),
                            assistance: cfg.get<boolean>('assistance', true),
                            maxDiagnostics: cfg.get<number>(
                                'diagnostics.maxProblems',
                                100,
                            ),
                            checkTimeoutMs: cfg.get<number>(
                                'checkTimeoutMs',
                                10000,
                            ),
                        },
                    },
                },
            );
        }),
    );
}

export function deactivate(): Thenable<void> {
    lifecycle = lifecycle.then(stop);
    return lifecycle;
}
