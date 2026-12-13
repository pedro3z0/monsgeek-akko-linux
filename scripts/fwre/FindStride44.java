import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.*;

public class FindStride44 extends GhidraScript {
    @Override
    public void run() throws Exception {
        Listing listing = currentProgram.getListing();
        InstructionIterator iter = listing.getInstructions(true);
        while (iter.hasNext()) {
            Instruction instr = iter.next();
            // Stride 44 calculation:
            // add.w r0, r6, r6, lsl #1  (r0 = r6 * 3)
            // add.w r1, r0, r6, lsl #3  (r1 = r6 * 11)
            // or anything multiplying by 11 or 44 or 0x2c
            String s = instr.toString();
            if (s.contains("lsl #0x3") && s.contains("add.w")) {
                println(String.format("0x%08X: %s", instr.getAddress().getOffset(), s));
            }
        }
    }
}
