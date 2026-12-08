const TraceDrawPlugin = {
  name: "Grade ENG-002",
  description: "Prova de duplicação em uma cópia sintética do Grade.",
  version: "0.1.0",
  commands: [{
    name: "Duplicar amostra do Grade (ENG-002)",
    run() {
      if (ActiveDocument.Name !== "grade-eng-002-working") {
        throw new Error("Abra a cópia sintética grade-eng-002-working.svg.");
      }
      if (ActivePage.Shapes.Count !== 1) {
        throw new Error("A cópia sintética deve conter uma única amostra. Desfaça ou reabra a cópia.");
      }
      if (ActiveSelection.Count !== 1) {
        throw new Error("Selecione a amostra da prova ENG-002.");
      }
      const sample = ActiveSelection.Item(1);
      if (sample.Name !== "grade-eng-002-sample") {
        throw new Error("Selecione a amostra da prova ENG-002.");
      }
      if (typeof sample.Duplicate !== "function") {
        throw new Error("Duplicação indisponível nesta sessão do TraceDraw.");
      }
      const bounds = [sample.CenterX, sample.CenterY, sample.SizeWidth, sample.SizeHeight];
      const expectedBounds = [35, 52.5, 30, 15];
      if (sample.Type !== "Curve" || !bounds.every((value, index) =>
        Math.abs(value - expectedBounds[index]) < 0.001
      )) {
        throw new Error("Geometria inesperada. Reabra a cópia sintética da prova ENG-002.");
      }
      sample.Duplicate(45, 0);
    },
  }],
};
