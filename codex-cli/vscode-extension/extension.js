const vscode = require("vscode");

function activate(context) {
  const start = vscode.commands.registerCommand("codexexp.start", async () => {
    const cwd = vscode.workspace.workspaceFolders?.[0]?.uri?.fsPath;
    const terminal = vscode.window.createTerminal({
      name: "Codex",
      cwd,
    });
    terminal.show(true);
    terminal.sendText("codex", true);
  });

  context.subscriptions.push(start);
}

function deactivate() {}

module.exports = { activate, deactivate };

