import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.*;

public class Find834Sets extends GhidraScript {
    @Override
    public void run() throws Exception {
        Listing listing = currentProgram.getListing();
        InstructionIterator iter = listing.getInstructions(true);
        while (iter.hasNext()) {
            Instruction instr = iter.next();
            String s = instr.toString();
            if (s.contains("0x834")) {
                println(String.format("0x%08X: %s", instr.getAddress().getOffset(), s));
            }
        }
    }
}
